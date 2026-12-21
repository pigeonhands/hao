//! The integrity protection (RSA-signed tamper detection).
//!
//! At build time the image is SHA-256 hashed and RSA-signed with an ephemeral
//! key; the 384-byte signature is appended as a trailer and the public key
//! embedded (as RSA XML). An injected `<Module>` cctor check reads the
//! assembly's own file, re-hashes all but the trailer, and verifies the
//! signature with the embedded public key via BCL crypto, exiting on mismatch.
//! Unlike the unkeyed FNV in [`AntiTamper`](super::anti_tamper::AntiTamper)
//! (anyone can recompute it), a signature can't be forged without the private
//! key — which is discarded after signing.
//!
//! Limitation: the runtime check fails open when `Assembly.Location` is empty
//! (an assembly loaded from bytes, a single-file bundle, or ReadyToRun/AOT) —
//! there is no on-disk image to re-hash and no portable managed way to read the
//! loaded module's own bytes, so such a deployment runs unverified. See the
//! inline note at the `Location` check.
//!
//! Feature-gated (`integrity`, on by default): build-time RSA/SHA-256 uses the
//! `rsa`/`sha2` crates; the runtime verify uses only BCL crypto, so it is
//! cross-platform. It is opt-in in the pipeline (requires [`Obfuscator::write`](crate::Obfuscator::write)
//! so the signature trailer is applied).
#![cfg(feature = "integrity")]

use std::sync::{Arc, OnceLock};

use rsa::pkcs1v15::Pkcs1v15Sign;
use rsa::traits::PublicKeyParts;
use rsa::{Generate, PrivateKey, PublicKey};
use sha2::{Digest, Sha256};

use crate::pipeline::{Context, Protection};
use crate::protections::tamper::{self, TamperAction};
use crate::protections::trailer::{self, MAGIC_INTEGRITY};
use crate::Result;
use hao::dotnet::WriterHook;
use hao::prelude::well_known::{
    AssemblyMethod, BufferMethod, FileMethod, HashAlgorithmNameMethod, RsaMethod,
    RsaSignaturePaddingMethod, Sha256Method, StringMethod, SystemReflectionType,
    SystemSecurityCryptographyType, SystemType,
};
use hao::prelude::*;

/// RSA-3072 signature length in bytes (the trailer length). Matches
/// [`PrivateKey::DEFAULT_BITS`] (3072) / 8, the size rsa's `generate` produces.
const SIG_LEN: i32 = 384;

/// An ephemeral RSA key pair for one obfuscation run.
#[derive(Debug)]
struct SigningKey {
    private: PrivateKey,
    /// The public key as an `RSAKeyValue` XML string (for `RSA.FromXmlString`).
    public_xml: String,
}

impl SigningKey {
    fn generate() -> Self {
        let private = PrivateKey::generate();
        let public = PublicKey::from(&private);
        let public_xml = format!(
            "<RSAKeyValue><Modulus>{}</Modulus><Exponent>{}</Exponent></RSAKeyValue>",
            base64(&public.n_bytes()),
            base64(&public.e_bytes()),
        );
        Self {
            private,
            public_xml,
        }
    }

    fn sign(&self, data: &[u8]) -> Vec<u8> {
        let hash = Sha256::digest(data);
        self.private
            .sign(Pkcs1v15Sign::new::<Sha256>(), &hash)
            .expect("rsa sign")
    }
}

/// The integrity protection.
///
/// Its key pair is generated when the protection first runs, so constructing
/// one is free; clones share the key pair. The key isn't reflectable, so under
/// the `reflect` feature this is an opaque type (construct it in Rust via
/// [`Integrity::new`]).
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
#[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
pub struct Integrity {
    key: Arc<OnceLock<SigningKey>>,
    action: TamperAction,
}

impl Integrity {
    /// An integrity protection with its own ephemeral key pair.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set what the injected check does when the signature does not verify. The
    /// default is [`TamperAction::Exit(0)`](TamperAction::Exit).
    pub fn on_tamper(mut self, action: TamperAction) -> Self {
        self.action = action;
        self
    }
}

/// Signs the final image and appends the signature as a trailer.
#[derive(Debug)]
struct SignHook {
    key: Arc<OnceLock<SigningKey>>,
}

impl WriterHook for SignHook {
    fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> hao::error::Result<()> {
        let sig = self.key.get_or_init(SigningKey::generate).sign(bytes);
        trailer::append_frame(bytes, &sig, MAGIC_INTEGRITY);
        Ok(())
    }

    fn image_bytes_phase(&self) -> hao::dotnet::ImageBytesPhase {
        // The signature covers every preceding byte, so the frame must be
        // appended after any in-place image edit and after the AntiTamper
        // frame it may be stacked with.
        hao::dotnet::ImageBytesPhase::Trailer
    }
}

impl Protection for Integrity {
    fn name(&self) -> &str {
        "integrity"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let key = self.key.get_or_init(SigningKey::generate);
        let verify = inject_verify(cx.module, key.public_xml.clone(), &self.action)?;
        super::inject_module_cctor_call(cx.module, verify);
        Ok(())
    }

    fn on_write(&self, options: &mut hao::dotnet::WriterOptions) {
        options.add_hook(Box::new(SignHook {
            key: self.key.clone(),
        }));
    }
}

/// Standard base64 of `data` (decoded by .NET when parsing the key XML).
fn base64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[(n >> 18 & 63) as usize] as char);
        out.push(T[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6 & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Injects `HaoIntegrity.Verify()`: read the assembly file, locate this
/// protection's frame, SHA-256 the body before it, and RSA-verify the frame's
/// signature against the embedded public key, `Environment.Exit(0)` on mismatch.
/// The straight-line crypto calls are expressed with [`managed_body!`]; locating
/// the frame and slicing the body/signature use the shared
/// [`trailer`](super::trailer) helpers.
fn inject_verify(
    module: &mut Module,
    public_xml: String,
    action: &TamperAction,
) -> Result<Entry<Method>> {
    let bytes = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));
    let asm_ty = module.import_well_known_type(SystemReflectionType::Assembly)?;
    let rsa_ty = module.import_well_known_type(SystemSecurityCryptographyType::RSA)?;
    let han_ty =
        module.import_well_known_type(SystemSecurityCryptographyType::HashAlgorithmName)?;
    let pad_ty =
        module.import_well_known_type(SystemSecurityCryptographyType::RSASignaturePadding)?;
    let exception = module.corlib_type(SystemType::Exception)?;

    let get_exec = module.import_well_known_method(AssemblyMethod::GetExecutingAssembly)?;
    let get_loc = module.import_well_known_method(AssemblyMethod::GetLocation)?;
    let is_null = module.import_well_known_method(StringMethod::IsNullOrEmpty)?;
    let read_all = module.import_well_known_method(FileMethod::ReadAllBytes)?;
    let block_copy = module.import_well_known_method(BufferMethod::BlockCopy)?;
    let sha_hash = module.import_well_known_method(Sha256Method::HashData)?;
    let rsa_create = module.import_well_known_method(RsaMethod::Create)?;
    let from_xml = module.import_well_known_method(RsaMethod::FromXmlString)?;
    let rsa_verify = module.import_well_known_method(RsaMethod::VerifyHash)?;
    let get_sha256 = module.import_well_known_method(HashAlgorithmNameMethod::GetSha256)?;
    let get_pkcs1 = module.import_well_known_method(RsaSignaturePaddingMethod::GetPkcs1)?;
    // The configured tamper response, emitted at both failure sites below.
    let on_tamper = tamper::action_emitter(module, action)?;

    // Locating this protection's frame and slicing the body/signature out of the
    // image use the shared trailer helpers (offset arithmetic + newarr),
    // so `Verify` is straight-line crypto calls.
    let frame_start_body = trailer::frame_start_body(MAGIC_INTEGRITY);
    let slice_body = trailer::slice_body(&mut *module, block_copy)?;

    let class = hao::dotnet_class! { &mut *module =>
        static class "".HaoIntegrity {
            fn FrameStart(data: { bytes.clone() }) -> i32 = frame_start_body;
            fn Slice(data: { bytes.clone() }, off: i32, len: i32) -> { bytes.clone() } = slice_body;
            fn Verify() -> () = managed {
                exception: exception,
                types {
                    Assembly: class(asm_ty),
                    Rsa: class(rsa_ty),
                    HashName: valuetype(han_ty),
                    Padding: class(pad_ty),
                },
                methods {
                    get_exec: static get_exec,
                    get_loc: virtual get_loc,
                    is_null: static is_null,
                    read_all: static read_all,
                    frame_start: static FrameStart,
                    slice: static Slice,
                    sha_hash: static sha_hash,
                    rsa_create: static rsa_create,
                    from_xml: virtual from_xml,
                    verify: virtual rsa_verify,
                    get_sha256: static get_sha256,
                    get_pkcs1: static get_pkcs1,
                },
                body {
                    let asm: Assembly = get_exec();
                    let loc: string = asm.get_loc();
                    // Known limitation (fail-open): `Assembly.Location` is the
                    // empty string for an assembly with no backing file on disk
                    // — one loaded from a byte array, embedded in a single-file
                    // bundle, or published ReadyToRun/AOT. There is no on-disk
                    // image to re-hash, and pure managed IL has no portable way
                    // to read the loaded module's own mapped bytes, so the check
                    // allows execution rather than breaking every such deploy.
                    // An attacker who can arrange an empty Location (e.g. by
                    // repackaging as single-file) therefore bypasses the check.
                    if is_null(loc) { return; }
                    let data: bytes = read_all(loc);
                    let start: i32 = frame_start(data);
                    let prefix: bytes = slice(data, 0, start);
                    let sig: bytes = slice(data, start, const SIG_LEN);
                    let hash: bytes = sha_hash(prefix);
                    let rsa: Rsa = rsa_create();
                    rsa.from_xml(str public_xml.clone());
                    let name: HashName = get_sha256();
                    let pad: Padding = get_pkcs1();
                    if rsa.verify(hash, sig, name, pad) { return; }
                    raw |e| { on_tamper(e); }
                },
                catch |e| {
                    // A thrown crypto exception means a tampered/broken image:
                    // fail closed rather than the DSL default of swallowing it.
                    e.pop();
                    on_tamper(e);
                },
            };
        }
    }?;

    let verify = class
        .get()
        .methods
        .iter()
        .find(|m| m.get().name == "Verify")
        .expect("Verify method")
        .clone();
    Ok(verify)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_round_trip() {
        let key = SigningKey::generate();
        let data = b"the quick brown fox";
        let sig = key.sign(data);
        assert_eq!(sig.len(), 384);

        let public = PublicKey::from(&key.private);
        let hash = Sha256::digest(data);
        public
            .verify(Pkcs1v15Sign::new::<Sha256>(), &hash, &sig)
            .expect("verifies");

        let mut bad = data.to_vec();
        bad[0] ^= 0xFF;
        assert!(public
            .verify(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(&bad), &sig)
            .is_err());
    }

    #[test]
    fn the_key_pair_is_generated_on_first_use_and_shared_by_clones() {
        let integrity = Integrity::default();
        let clone = integrity.clone();
        assert!(
            integrity.key.get().is_none(),
            "constructing must not pay for a key"
        );

        let mut image = b"image".to_vec();
        SignHook {
            key: clone.key.clone(),
        }
        .on_image_bytes(&mut image)
        .unwrap();
        let key = integrity
            .key
            .get()
            .expect("the hook generated the shared key");
        assert_eq!(
            image[5..5 + SIG_LEN as usize],
            key.sign(b"image"),
            "the signature comes from the key pair every clone sees"
        );
    }

    #[test]
    fn base64_matches_std() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn public_xml_well_formed() {
        let key = SigningKey::generate();
        assert!(key.public_xml.starts_with("<RSAKeyValue><Modulus>"));
        assert!(key.public_xml.ends_with("</Exponent></RSAKeyValue>"));
    }
}
