//! The integrity protection (RSA-signed tamper detection).
//!
//! At build time the image is SHA-256 hashed and RSA-signed with an ephemeral
//! key; the 256-byte signature is appended as a trailer and the public key
//! embedded (as RSA XML). An injected `<Module>` cctor check reads the
//! assembly's own file, re-hashes all but the trailer, and verifies the
//! signature with the embedded public key via BCL crypto, exiting on mismatch.
//! Unlike the unkeyed FNV in [`AntiTamper`](super::anti_tamper::AntiTamper)
//! (anyone can recompute it), a signature can't be forged without the private
//! key — which is discarded after signing.
//!
//! Feature-gated (`integrity`, on by default): build-time RSA/SHA-256 uses the
//! `rsa`/`sha2` crates; the runtime verify uses only BCL crypto, so it is
//! cross-platform. It is opt-in in the pipeline (requires [`Obfuscator::write`]
//! so the signature trailer is applied).
#![cfg(feature = "integrity")]

use std::sync::Arc;

use rsa::pkcs1v15::Pkcs1v15Sign;
use rsa::traits::PublicKeyParts;
use rsa::{RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256};

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::dotnet::WriterHook;
use hao::prelude::well_known::{
    AssemblyMethod, BufferMethod, EnvironmentMethod, FileMethod, HashAlgorithmNameMethod,
    RsaMethod, RsaSignaturePaddingMethod, Sha256Method, StringMethod, SystemReflectionType,
    SystemSecurityCryptographyType, SystemType, WellKnown,
};
use hao::prelude::*;

/// RSA-2048 signature length in bytes (the trailer length).
const SIG_LEN: i32 = 256;

/// An ephemeral RSA key pair for one obfuscation run.
#[derive(Debug)]
struct SigningKey {
    private: RsaPrivateKey,
    /// The public key as an `RSAKeyValue` XML string (for `RSA.FromXmlString`).
    public_xml: String,
}

impl SigningKey {
    fn generate() -> Self {
        let mut rng = rand::thread_rng();
        let private = RsaPrivateKey::new(&mut rng, 2048).expect("rsa keygen");
        let public = RsaPublicKey::from(&private);
        let public_xml = format!(
            "<RSAKeyValue><Modulus>{}</Modulus><Exponent>{}</Exponent></RSAKeyValue>",
            base64(&public.n().to_bytes_be()),
            base64(&public.e().to_bytes_be()),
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
#[derive(Debug, Clone)]
pub struct Integrity {
    key: Arc<SigningKey>,
}

impl Default for Integrity {
    fn default() -> Self {
        Self {
            key: Arc::new(SigningKey::generate()),
        }
    }
}

impl Integrity {
    /// An integrity protection with a fresh ephemeral key pair.
    pub fn new() -> Self {
        Self::default()
    }
}

/// Signs the final image and appends the signature as a trailer.
#[derive(Debug)]
struct SignHook {
    key: Arc<SigningKey>,
}

impl WriterHook for SignHook {
    fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> hao::error::Result<()> {
        let sig = self.key.sign(bytes);
        bytes.extend_from_slice(&sig);
        Ok(())
    }
}

impl Protection for Integrity {
    fn name(&self) -> &str {
        "integrity"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let verify = inject_verify(cx.module, self.key.public_xml.clone())?;
        super::inject_module_cctor_call(cx.module, verify);
        Ok(())
    }

    fn writer_hook(&self) -> Option<Box<dyn WriterHook>> {
        Some(Box::new(SignHook {
            key: self.key.clone(),
        }))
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

/// Injects `HaoIntegrity.Verify()`: read the assembly file, SHA-256 all but
/// the signature trailer, and RSA-verify it against the embedded public key,
/// `Environment.Exit(0)` on mismatch. The straight-line crypto calls are
/// expressed with [`managed_body!`]; the two array slices (which need offset
/// arithmetic and `newarr`) are hand-emitted `Head`/`Tail` helpers.
fn inject_verify(module: &mut Module, public_xml: String) -> Result<Entry<Method>> {
    let byte_array = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));
    let byte_tok: MemberToken = module.corlib_type(SystemType::Byte)?.into();

    // Local types the verify body names.
    let asm_ty = module
        .import_well_known_type(WellKnown::SystemReflection(SystemReflectionType::Assembly))?;
    let rsa_ty = module.import_well_known_type(WellKnown::SystemSecurityCryptography(
        SystemSecurityCryptographyType::RSA,
    ))?;
    let han_ty = module.import_well_known_type(WellKnown::SystemSecurityCryptography(
        SystemSecurityCryptographyType::HashAlgorithmName,
    ))?;
    let pad_ty = module.import_well_known_type(WellKnown::SystemSecurityCryptography(
        SystemSecurityCryptographyType::RSASignaturePadding,
    ))?;
    let exception = module.corlib_type(SystemType::Exception)?;

    // BCL methods the runtime calls.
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
    let exit = module.import_well_known_method(EnvironmentMethod::Exit)?;

    let class = module.add_static_class("", "HaoIntegrity")?;

    // `Head(src, trailer)` = the first `src.Length - trailer` bytes;
    // `Tail(src, trailer)` = the last `trailer` bytes. The offset arithmetic
    // and `newarr` don't fit the linear call DSL, so they're hand-emitted —
    // which keeps `Verify` itself straight-line.
    let slice_sig =
        || MethodSig::new_static(byte_array.clone(), vec![byte_array.clone(), TypeSig::INT32]);
    let newarr = |bt: &MemberToken| Instruction::new(OpCode::Newarr, Operand::Token(bt.clone()));

    let head = {
        let (ba, bc, bt) = (byte_array.clone(), block_copy.clone(), byte_tok.clone());
        class.add_method(
            Method::public_static("Head", slice_sig()).with_body(Emitter::build(move |e| {
                let out_len = e.declare_local(TypeSig::INT32);
                let result = e.declare_local(ba.clone());
                // out_len = src.Length - trailer
                e.ldarg(0).op(OpCode::Ldlen).op(OpCode::Conv_I4);
                e.ldarg(1).op(OpCode::Sub).stloc(out_len);
                // result = new byte[out_len]; BlockCopy(src, 0, result, 0, out_len)
                e.ldloc(out_len).emit(newarr(&bt)).stloc(result);
                e.ldarg(0).ldc_i4(0).ldloc(result).ldc_i4(0).ldloc(out_len);
                e.call(bc).ldloc(result).ret();
            })),
        )
    };
    let tail = {
        let (ba, bc, bt) = (byte_array.clone(), block_copy.clone(), byte_tok.clone());
        class.add_method(
            Method::public_static("Tail", slice_sig()).with_body(Emitter::build(move |e| {
                let result = e.declare_local(ba.clone());
                // result = new byte[trailer]; BlockCopy(src, src.Length - trailer, result, 0, trailer)
                e.ldarg(1).emit(newarr(&bt)).stloc(result);
                e.ldarg(0);
                e.ldarg(0)
                    .op(OpCode::Ldlen)
                    .op(OpCode::Conv_I4)
                    .ldarg(1)
                    .op(OpCode::Sub);
                e.ldloc(result).ldc_i4(0).ldarg(1);
                e.call(bc).ldloc(result).ret();
            })),
        )
    };

    let bytes = byte_array; // the byte[] local type used throughout Verify
    let body = hao::managed_body! {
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
            head: static MemberToken::Method(head.clone()),
            tail: static MemberToken::Method(tail.clone()),
            sha_hash: static sha_hash,
            rsa_create: static rsa_create,
            from_xml: virtual from_xml,
            verify: virtual rsa_verify,
            get_sha256: static get_sha256,
            get_pkcs1: static get_pkcs1,
            exit: static exit,
        },
        result: (),
        body {
            let asm: Assembly = get_exec();
            let loc: string = asm.get_loc();
            if is_null(loc) { return; }
            let data: bytes = read_all(loc);
            let prefix: bytes = head(data, const SIG_LEN);
            let sig: bytes = tail(data, const SIG_LEN);
            let hash: bytes = sha_hash(prefix);
            let rsa: Rsa = rsa_create();
            rsa.from_xml(str public_xml.clone());
            let name: HashName = get_sha256();
            let pad: Padding = get_pkcs1();
            if rsa.verify(hash, sig, name, pad) { return; }
            exit(const 0);
        },
        catch |e| {
            // A thrown crypto exception means a tampered or broken image:
            // fail closed (exit) rather than the DSL default of swallowing it.
            e.pop();
            e.ldc_i4(0);
            exit.emit_call(e);
        },
    };

    Ok(class.add_method(
        Method::public_static("Verify", MethodSig::new_static(TypeSig::VOID, vec![]))
            .with_body(body),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_round_trip() {
        let key = SigningKey::generate();
        let data = b"the quick brown fox";
        let sig = key.sign(data);
        assert_eq!(sig.len(), 256);

        let public = RsaPublicKey::from(&key.private);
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
