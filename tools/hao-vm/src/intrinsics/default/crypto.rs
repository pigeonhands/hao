//! `System.Security.Cryptography` hashing intrinsics: `SHA256`/`SHA1`/`MD5`.
//!
//! These are pure value intrinsics — bytes in, the concrete digest out — so an
//! integrity check or a key-derivation step that hashes a known buffer folds
//! statically. Two call shapes are modeled:
//!
//! - static `SHA256.HashData(byte[])` — the digest directly; the algorithm is
//!   fixed by the declaring type.
//! - instance `hash.ComputeHash(byte[])` after `SHA256.Create()` — `Create`
//!   yields a modeled [`HashObject`] carrying the algorithm, and `ComputeHash`
//!   (declared on `HashAlgorithm`, or the concrete type) reads it back.
//!
//! Block ciphers are out of scope: an `Aes`/`ICryptoTransform` intrinsic — which
//! would carry key/IV/mode state on a native object much like [`HashObject`] and
//! transform on `TransformFinalBlock` — would plug in here as more arms.

use hao::prelude::well_known::{
    HashAlgorithmMethod, Md5Method, Sha1Method, Sha256Method, WellKnownMethod,
};

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::{Native, NativeObject, Value};

/// A hash algorithm the interpreter can compute.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HashAlgo {
    Sha1,
    Sha256,
    Md5,
}

impl HashAlgo {
    /// The digest of `bytes` under this algorithm.
    fn digest(self, bytes: &[u8]) -> Vec<u8> {
        match self {
            HashAlgo::Sha1 => {
                use sha1::{Digest, Sha1};
                Sha1::digest(bytes).to_vec()
            }
            HashAlgo::Sha256 => {
                use sha2::{Digest, Sha256};
                Sha256::digest(bytes).to_vec()
            }
            HashAlgo::Md5 => {
                use md5::{Digest, Md5};
                Md5::digest(bytes).to_vec()
            }
        }
    }
}

/// A modeled `HashAlgorithm` instance (from `SHA256.Create()`, …): just the
/// algorithm, so a later `ComputeHash` knows which digest to produce.
#[derive(Debug)]
pub(crate) struct HashObject {
    algo: HashAlgo,
}

impl NativeObject for HashObject {
    fn type_name(&self) -> &'static str {
        "HashAlgorithm"
    }
}

/// The algorithm a hash type's static methods use.
fn algorithm(method: WellKnownMethod) -> Option<HashAlgo> {
    Some(match method {
        WellKnownMethod::Sha256(_) => HashAlgo::Sha256,
        WellKnownMethod::Sha1(_) => HashAlgo::Sha1,
        WellKnownMethod::Md5(_) => HashAlgo::Md5,
        _ => return None,
    })
}

/// `SHA256`, `SHA1` and `MD5`: the static `HashData` and `Create`, and
/// `ComputeHash` on any `HashAlgorithm`.
pub(super) fn call(method: WellKnownMethod, emu: &mut Emulator) -> Option<Intrinsic> {
    use WellKnownMethod as W;
    match method {
        // `hash.ComputeHash(bytes)`: pop the buffer and the receiver; the
        // receiver carries which algorithm (set at `Create`).
        W::Sha256(Sha256Method::ComputeHash)
        | W::Sha1(Sha1Method::ComputeHash)
        | W::Md5(Md5Method::ComputeHash)
        | W::HashAlgorithm(HashAlgorithmMethod::ComputeHash) => {
            let bytes = emu.pop().as_bytes()?;
            let algo = emu.pop().as_native()?.with::<HashObject, _>(|h| h.algo)?;
            emu.push(Value::byte_array(&algo.digest(&bytes)));
        }
        // `Algo.HashData(bytes)`: static, one argument.
        W::Sha256(Sha256Method::HashData)
        | W::Sha1(Sha1Method::HashData)
        | W::Md5(Md5Method::HashData) => {
            let algo = algorithm(method)?;
            let bytes = emu.pop().as_bytes()?;
            emu.push(Value::byte_array(&algo.digest(&bytes)));
        }
        // `Algo.Create()`: static, no arguments; push the modeled instance.
        W::Sha256(Sha256Method::Create)
        | W::Sha1(Sha1Method::Create)
        | W::Md5(Md5Method::Create) => {
            let algo = algorithm(method)?;
            emu.push(Value::Native(Native::new(HashObject { algo })));
        }
        _ => return Some(Intrinsic::Unhandled),
    }
    Some(Intrinsic::Applied)
}
