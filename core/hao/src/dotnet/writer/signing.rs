//! Strong-name signing of the written image (the `signing` feature).
//!
//! A strong name is an RSA signature over a hash of the whole PE file, with the
//! checksum field, the Authenticode certificate directory and the signature
//! blob itself excluded (II.6.2.1.3). [`SnkKey::from_snk`] parses a CAPI key
//! blob — the raw `sn -k` output — and [`sign`](SnkKey::sign) produces the
//! signature, which the writer stores byte-reversed in the slot it reserves at
//! `IMAGE_COR20_HEADER.StrongNameSignature`.
#![cfg(feature = "signing")]

use rsa::pkcs1v15::Pkcs1v15Sign;
use rsa::{BoxedUint, PrivateKey};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::error::{HaoError, Result};

/// Which hash a strong name is computed over, chosen from the assembly's
/// `HashAlgId` (`CALG_SHA1` = `0x8004`, `CALG_SHA_256` = `0x800C`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnHash {
    Sha1,
    Sha256,
}

impl SnHash {
    /// The hash for an assembly `HashAlgId`; classic strong names use SHA-1.
    pub(crate) fn from_alg_id(alg_id: u32) -> Self {
        match alg_id {
            0x0000_800C => Self::Sha256,
            _ => Self::Sha1,
        }
    }
}

/// A parsed strong-name key: an RSA key pair (for real signing) or just the
/// public modulus size (for delay-signing), from a CAPI SNK blob.
#[derive(Debug, Clone)]
pub struct SnkKey {
    /// The private key, when the blob is a full key pair; `None` delay-signs.
    private: Option<PrivateKey>,
    /// The modulus size in bytes, which is the size of the signature slot.
    modulus_len: usize,
}

fn bad(msg: &str) -> HaoError {
    HaoError::WriteError(format!("strong name key: {msg}"))
}

fn le_u32(blob: &[u8], at: usize) -> Result<u32> {
    blob.get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| bad("blob ends mid-field"))
}

impl SnkKey {
    /// Parses a CAPI key blob — a `PUBLICKEYBLOB` (`sn -p`) or a full
    /// `PRIVATEKEYBLOB` (`sn -k`), optionally wrapped in the 12-byte
    /// `StrongNamePublicKey` header. A private blob signs for real; a public
    /// blob delay-signs (reserves the slot and sets the flag, no signature).
    pub fn from_snk(blob: &[u8]) -> Result<Self> {
        // An `sn -p` public key is a 12-byte header (SigAlgId, HashAlgId,
        // cbPublicKey) followed by the CAPI blob; skip it if present.
        let blob = match blob.first() {
            Some(0x00) if blob.len() > 12 => &blob[12..],
            _ => blob,
        };

        let btype = *blob.first().ok_or_else(|| bad("empty blob"))?;
        let is_private = match btype {
            0x07 => true,  // PRIVATEKEYBLOB
            0x06 => false, // PUBLICKEYBLOB
            other => return Err(bad(&format!("unknown blob type {other:#x}"))),
        };
        // BLOBHEADER (8) then RSAPUBKEY: magic (4), bitlen (4), pubexp (4).
        let magic = le_u32(blob, 8)?;
        // "RSA1" (public) or "RSA2" (private), little-endian.
        if magic != 0x3141_5352 && magic != 0x3241_5352 {
            return Err(bad("not an RSA key blob"));
        }
        let bitlen = le_u32(blob, 12)? as usize;
        let pubexp = le_u32(blob, 16)?;
        let modulus_len = bitlen / 8;
        if modulus_len == 0 {
            return Err(bad("zero-length modulus"));
        }

        let mut pos = 20;
        let mut take = |len: usize| -> Result<&[u8]> {
            let slice = blob
                .get(pos..pos + len)
                .ok_or_else(|| bad("blob ends mid-integer"))?;
            pos += len;
            Ok(slice)
        };
        let _modulus = take(modulus_len)?;

        let private = if is_private {
            // prime1, prime2 are each half the modulus width; the rest of the
            // blob (exponents, coefficient, private exponent) is not needed:
            // `from_primes` rebuilds the modulus and private exponent.
            let half = bitlen / 16;
            let p = BoxedUint::from_le_slice_vartime(take(half)?);
            let q = BoxedUint::from_le_slice_vartime(take(half)?);
            let e = BoxedUint::from(pubexp as u64);
            let key = PrivateKey::from_primes(vec![p, q], e)
                .map_err(|e| bad(&format!("invalid key pair ({e})")))?;
            Some(key)
        } else {
            None
        };

        Ok(Self {
            private,
            modulus_len,
        })
    }

    /// The size, in bytes, of the signature slot to reserve.
    pub(crate) fn signature_len(&self) -> usize {
        self.modulus_len
    }

    /// Whether a real signature can be produced (a full key pair was given).
    pub(crate) fn can_sign(&self) -> bool {
        self.private.is_some()
    }

    /// Signs `data` with PKCS#1 v1.5 over the chosen hash, returning the raw
    /// big-endian signature (the caller reverses it for the slot).
    pub(crate) fn sign(&self, hash: SnHash, data: &[u8]) -> Result<Vec<u8>> {
        let private = self
            .private
            .as_ref()
            .ok_or_else(|| bad("no private key to sign with"))?;
        let sig = match hash {
            SnHash::Sha1 => private.sign(Pkcs1v15Sign::new::<Sha1>(), &Sha1::digest(data)),
            SnHash::Sha256 => private.sign(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(data)),
        };
        sig.map_err(|e| bad(&format!("signing failed ({e})")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::module::{ModuleKind, TargetRuntime};
    use crate::dotnet::WriterOptions;
    use crate::Module;
    use pewter::pe::definition::PEImageDef;
    use pewter::pe::sections::cor20::Cor20Flags;
    use rsa::PublicKey;

    /// Generates a 1024-bit keypair SNK with Mono's `sn`, or `None` if absent.
    fn generate_snk() -> Option<Vec<u8>> {
        let dir = std::env::temp_dir().join(format!("hao-snk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join("test.snk");
        let status = std::process::Command::new("sn")
            .args(["-q", "-k", "1024"])
            .arg(&path)
            .status()
            .ok()?;
        status.success().then(|| std::fs::read(&path).ok())?
    }

    /// The public key carried in a CAPI SNK blob, for verifying signatures.
    fn public_from_blob(blob: &[u8]) -> PublicKey {
        let bitlen = u32::from_le_bytes(blob[12..16].try_into().unwrap()) as usize;
        let pubexp = u32::from_le_bytes(blob[16..20].try_into().unwrap());
        let modulus = &blob[20..20 + bitlen / 8];
        let n = BoxedUint::from_le_slice_vartime(modulus);
        let e = BoxedUint::from(pubexp as u64);
        PublicKey::new(n, e).unwrap()
    }

    #[test]
    fn snk_parse_sign_round_trip() {
        let Some(blob) = generate_snk() else {
            eprintln!("skipping: `sn` is not available");
            return;
        };
        let key = SnkKey::from_snk(&blob).unwrap();
        assert!(key.can_sign());
        assert_eq!(key.signature_len(), 128); // 1024-bit modulus

        let data = b"hao strong name test";
        let sig = key.sign(SnHash::Sha1, data).unwrap();
        assert_eq!(sig.len(), key.signature_len());

        // The reconstructed key pair signs what its own public half verifies.
        public_from_blob(&blob)
            .verify(Pkcs1v15Sign::new::<Sha1>(), &Sha1::digest(data), &sig)
            .expect("signature verifies against the SNK public key");
    }

    #[test]
    fn write_signs_and_sets_the_flag() {
        let Some(blob) = generate_snk() else {
            eprintln!("skipping: `sn` is not available");
            return;
        };
        let key = SnkKey::from_snk(&blob).unwrap();
        let sig_len = key.signature_len();

        let module = Module::new("Signed", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let bytes = module
            .write_with_options(WriterOptions::default().with_signing_key(key))
            .expect("signed write");

        // The reloaded COR20 header carries the flag and a sized slot.
        let reloaded = Module::from_bytes(&bytes).unwrap();
        assert!(reloaded
            .cor20
            .flags
            .contains(Cor20Flags::STRONG_NAME_SIGNED));
        let dir = reloaded.cor20.strong_name_signature;
        assert_eq!(dir.size as usize, sig_len);

        // The slot holds a (byte-reversed) non-zero signature.
        let image = PEImageDef::parse(&bytes).unwrap();
        let slot = image.data_at_rva(dir.virtual_address).unwrap();
        assert!(
            slot[..sig_len].iter().any(|&b| b != 0),
            "signature slot was left empty"
        );
    }
}
