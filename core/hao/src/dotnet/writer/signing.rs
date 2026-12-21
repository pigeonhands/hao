//! Strong-name signing of the written image (the `signing` feature).
//!
//! A strong name is an RSA signature over a hash of the PE image (II.6.2.1.3):
//! the headers up to the end of the section table (without their alignment
//! padding), with the checksum and the Authenticode certificate directory
//! entry taken as zero, then each section's raw data in section-table order
//! with the signature blob itself left out. Bytes after the last section are
//! not covered. [`SnkKey::from_snk`] parses a CAPI key blob — the raw `sn -k`
//! output — and [`sign`](SnkKey::sign) produces the signature, which the writer
//! stores byte-reversed in the slot it reserves at
//! `IMAGE_COR20_HEADER.StrongNameSignature`.
#![cfg(feature = "signing")]

use std::ops::Range;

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
    /// The signature hash named by a strong-name public key blob (the
    /// `Assembly.PublicKey` column): its 12-byte header is `SigAlgId`,
    /// `HashAlgId`, `cbPublicKey`. A missing or unrecognised `HashAlgId` means
    /// SHA-1, the classic strong-name hash. The assembly's own `HashAlgId`
    /// column governs file hashes, not the signature.
    pub(crate) fn from_public_key(public_key: &[u8]) -> Self {
        match public_key.get(4..8) {
            Some(alg_id) if alg_id == 0x0000_800Cu32.to_le_bytes() => Self::Sha256,
            Some(_) | None => Self::Sha1,
        }
    }

    /// The digest of the concatenation of `parts`.
    fn digest<'a>(self, parts: impl Iterator<Item = &'a [u8]>) -> Vec<u8> {
        fn digest_with<'a, D: Digest>(parts: impl Iterator<Item = &'a [u8]>) -> Vec<u8> {
            let mut hasher = D::new();
            for part in parts {
                hasher.update(part);
            }
            hasher.finalize().to_vec()
        }
        match self {
            Self::Sha1 => digest_with::<Sha1>(parts),
            Self::Sha256 => digest_with::<Sha256>(parts),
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

    /// Signs `digest` (computed with `hash`) with PKCS#1 v1.5, returning the raw
    /// big-endian signature (the caller reverses it for the slot).
    pub(crate) fn sign_digest(&self, hash: SnHash, digest: &[u8]) -> Result<Vec<u8>> {
        let private = self
            .private
            .as_ref()
            .ok_or_else(|| bad("no private key to sign with"))?;
        let sig = match hash {
            SnHash::Sha1 => private.sign(Pkcs1v15Sign::new::<Sha1>(), digest),
            SnHash::Sha256 => private.sign(Pkcs1v15Sign::new::<Sha256>(), digest),
        };
        sig.map_err(|e| bad(&format!("signing failed ({e})")))
    }
}

fn image_error(msg: &str) -> HaoError {
    HaoError::WriteError(format!("strong name: {msg}"))
}

/// A little-endian field of a serialized image.
fn read_le<const N: usize>(image: &[u8], at: usize) -> Result<[u8; N]> {
    image
        .get(at..at + N)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| image_error("PE header is truncated"))
}

/// The header fields of a serialized image the strong-name hash depends on.
struct ImageLayout {
    checksum_at: usize,
    certificate_entry_at: usize,
    headers_end: usize,
    /// `(virtual_address, virtual_size, raw_offset, raw_size)` per section, in
    /// section-table order.
    sections: Vec<(u32, u32, usize, usize)>,
}

impl ImageLayout {
    fn parse(image: &[u8]) -> Result<Self> {
        let pe = u32::from_le_bytes(read_le(image, 0x3C)?) as usize;
        if image.get(pe..pe + 4) != Some(b"PE\0\0".as_slice()) {
            return Err(image_error("no PE signature"));
        }
        let coff = pe + 4;
        let section_count = u16::from_le_bytes(read_le(image, coff + 2)?) as usize;
        let optional_size = u16::from_le_bytes(read_le(image, coff + 16)?) as usize;
        let optional = coff + 20;
        let directories = match u16::from_le_bytes(read_le(image, optional)?) {
            0x10B => optional + 96,
            0x20B => optional + 112,
            _ => return Err(image_error("unknown optional header magic")),
        };
        let table = optional + optional_size;
        let headers_end = table + section_count * 40;
        if headers_end > image.len() {
            return Err(image_error("section table is truncated"));
        }
        let mut sections = Vec::with_capacity(section_count);
        for index in 0..section_count {
            let header = table + index * 40;
            let field = |offset: usize| -> Result<u32> {
                Ok(u32::from_le_bytes(read_le(image, header + offset)?))
            };
            sections.push((
                field(12)?,
                field(8)?,
                field(20)? as usize,
                field(16)? as usize,
            ));
        }
        Ok(Self {
            // CheckSum sits 64 bytes into both PE32 and PE32+ optional headers;
            // the certificate table is data directory 4.
            checksum_at: optional + 64,
            certificate_entry_at: directories + 4 * 8,
            headers_end,
            sections,
        })
    }

    /// The file range of `len` bytes at `rva`.
    fn file_range(&self, rva: u32, len: usize) -> Result<Range<usize>> {
        self.sections
            .iter()
            .find(|&&(va, virtual_size, _, raw_size)| {
                rva >= va && rva - va < virtual_size.max(raw_size as u32)
            })
            .map(|&(va, _, raw_offset, _)| {
                let start = raw_offset + (rva - va) as usize;
                start..start + len
            })
            .ok_or_else(|| image_error("signature slot is outside every section"))
    }
}

/// Signs serialized images in place: the strong-name signature at a reserved
/// slot, then the PE checksum.
pub(crate) struct StrongNameSigner<'k> {
    key: &'k SnkKey,
    hash: SnHash,
    slot_rva: u32,
    /// The digest the last signature was made over, to tell whether a later
    /// edit to the image touched the signed content.
    signed_digest: Vec<u8>,
}

impl<'k> StrongNameSigner<'k> {
    /// A signer for the `key.signature_len()`-byte slot at `slot_rva`, hashing
    /// with the algorithm `public_key` (the assembly's) names.
    pub(crate) fn new(key: &'k SnkKey, public_key: &[u8], slot_rva: u32) -> Self {
        Self {
            key,
            hash: SnHash::from_public_key(public_key),
            slot_rva,
            signed_digest: Vec::new(),
        }
    }

    /// The strong-name hash of `image`, fed from the image in place.
    fn digest(&self, image: &[u8], layout: &ImageLayout) -> Result<Vec<u8>> {
        let slot = layout.file_range(self.slot_rva, self.key.signature_len())?;
        let mut headers = image[..layout.headers_end].to_vec();
        headers[layout.checksum_at..layout.checksum_at + 4].fill(0);
        headers[layout.certificate_entry_at..layout.certificate_entry_at + 8].fill(0);
        let sections = layout
            .sections
            .iter()
            .flat_map(|&(_, _, raw_offset, raw_size)| {
                let end = (raw_offset + raw_size).min(image.len());
                let start = raw_offset.min(end);
                [
                    &image[start..slot.start.clamp(start, end)],
                    &image[slot.end.clamp(start, end)..end],
                ]
            });
        Ok(self
            .hash
            .digest(std::iter::once(headers.as_slice()).chain(sections)))
    }

    /// Signs `image` (when the key can sign; a delay-signing key leaves the
    /// slot zero) and recomputes its checksum.
    pub(crate) fn sign(&mut self, image: &mut [u8]) -> Result<()> {
        let layout = ImageLayout::parse(image)?;
        let digest = self.digest(image, &layout)?;
        self.sign_with_digest(image, &layout, digest)
    }

    /// Re-signs `image` if an edit since the last [`sign`](Self::sign) changed
    /// the signed content. Bytes outside it (a trailer after the last section,
    /// the checksum) don't count, so appending a trailer keeps the signature.
    pub(crate) fn resign_if_changed(&mut self, image: &mut [u8]) -> Result<()> {
        let layout = ImageLayout::parse(image)?;
        let digest = self.digest(image, &layout)?;
        if digest != self.signed_digest {
            self.sign_with_digest(image, &layout, digest)?;
        }
        Ok(())
    }

    fn sign_with_digest(
        &mut self,
        image: &mut [u8],
        layout: &ImageLayout,
        digest: Vec<u8>,
    ) -> Result<()> {
        if self.key.can_sign() {
            let mut signature = self.key.sign_digest(self.hash, &digest)?;
            signature.reverse();
            let slot = layout.file_range(self.slot_rva, signature.len())?;
            image
                .get_mut(slot)
                .ok_or_else(|| image_error("signature slot is past the end of the file"))?
                .copy_from_slice(&signature);
        }
        self.signed_digest = digest;
        let checksum = pewter::pe::definition::pe_checksum(image, layout.checksum_at);
        image[layout.checksum_at..layout.checksum_at + 4].copy_from_slice(&checksum.to_le_bytes());
        Ok(())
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

    /// A temp directory unique to this call, so tests running in parallel in
    /// one process never share key files.
    fn scratch_dir(prefix: &str) -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let index = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!("{prefix}-{}-{index}", std::process::id()))
    }

    /// Generates a 1024-bit keypair SNK with Mono's `sn`, or `None` if absent.
    fn generate_snk() -> Option<Vec<u8>> {
        let dir = scratch_dir("hao-snk");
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
        let sig = key.sign_digest(SnHash::Sha1, &Sha1::digest(data)).unwrap();
        assert_eq!(sig.len(), key.signature_len());

        // The reconstructed key pair signs what its own public half verifies.
        public_from_blob(&blob)
            .verify(Pkcs1v15Sign::new::<Sha1>(), &Sha1::digest(data), &sig)
            .expect("signature verifies against the SNK public key");
    }

    /// Extracts the `sn -p` public key (with its 12-byte header) of `snk`.
    fn public_key_of(snk: &[u8]) -> Option<Vec<u8>> {
        let dir = scratch_dir("hao-snk-pub");
        std::fs::create_dir_all(&dir).ok()?;
        let (pair, public) = (dir.join("pair.snk"), dir.join("public.snk"));
        std::fs::write(&pair, snk).ok()?;
        let status = std::process::Command::new("sn")
            .arg("-q")
            .arg("-p")
            .arg(&pair)
            .arg(&public)
            .status()
            .ok()?;
        status.success().then(|| std::fs::read(&public).ok())?
    }

    /// Runs `sn -v` (an independent strong-name verifier) over `image`.
    fn sn_verifies(image: &[u8], name: &str) -> bool {
        let dir = scratch_dir("hao-snv");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}.dll"));
        std::fs::write(&path, image).unwrap();
        let output = std::process::Command::new("sn")
            .arg("-v")
            .arg(&path)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        output.status.success() && text.contains("is strongnamed")
    }

    /// A module whose assembly carries `snk`'s public key, with a method body
    /// and a resource so several kinds of section data are signed.
    fn keyed_module(public_key: Vec<u8>) -> Module {
        let module = Module::new("Signed", ModuleKind::Dll, TargetRuntime::NetCore(9));
        module.assembly.as_ref().unwrap().get_mut().public_key = public_key;
        module
    }

    #[test]
    fn signed_image_verifies_with_sn() {
        let Some(blob) = generate_snk() else {
            eprintln!("skipping: `sn` is not available");
            return;
        };
        let public_key = public_key_of(&blob).unwrap();
        let key = SnkKey::from_snk(&blob).unwrap();
        let bytes = keyed_module(public_key)
            .write_with_options(WriterOptions::default().with_signing_key(key))
            .expect("signed write");
        assert!(sn_verifies(&bytes, "plain"), "sn -v rejected the signature");
    }

    /// A hook that patches the PE header after serialization invalidates the
    /// signature unless the image is (re)signed after the hook.
    #[test]
    fn signature_covers_image_byte_hooks() {
        let Some(blob) = generate_snk() else {
            eprintln!("skipping: `sn` is not available");
            return;
        };
        let public_key = public_key_of(&blob).unwrap();
        let key = SnkKey::from_snk(&blob).unwrap();
        let mut shrink = crate::dotnet::ShrinkDataDirectoriesHook::with_count(16);
        struct Stamp;
        impl crate::dotnet::WriterHook for Stamp {
            fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> crate::error::Result<()> {
                // The DOS stub's message is hashed but never interpreted.
                let at = bytes.windows(4).position(|w| w == b"This").unwrap();
                bytes[at..at + 4].copy_from_slice(b"THIS");
                Ok(())
            }
        }
        let bytes = keyed_module(public_key)
            .write_with_options(
                WriterOptions::default()
                    .with_hook(&mut shrink)
                    .with_hook(&mut Stamp)
                    .with_signing_key(key),
            )
            .expect("signed write");
        assert!(bytes.windows(4).any(|w| w == b"THIS"));
        assert!(
            sn_verifies(&bytes, "hooked"),
            "sn -v rejected the signature"
        );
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
