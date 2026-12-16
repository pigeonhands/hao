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
//! transform on `TransformFinalBlock` — would plug in here as another `Op`.

use hao::prelude::well_known::{HashAlgorithmMethod, Md5Method, Sha1Method, Sha256Method};

use crate::emul::Emulator;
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// Static `HashData(byte[])` — algorithm fixed by the declaring type.
    HashData(HashAlgo),
    /// Static `Create()` — a fresh modeled [`HashObject`] for that algorithm.
    Create(HashAlgo),
    /// Instance `ComputeHash(byte[])` — algorithm taken from the receiver.
    ComputeHash,
}

pub(super) fn sha256(m: Sha256Method) -> Option<Op> {
    Some(match m {
        Sha256Method::HashData => Op::HashData(HashAlgo::Sha256),
        Sha256Method::Create => Op::Create(HashAlgo::Sha256),
        Sha256Method::ComputeHash => Op::ComputeHash,
    })
}

pub(super) fn sha1(m: Sha1Method) -> Option<Op> {
    Some(match m {
        Sha1Method::HashData => Op::HashData(HashAlgo::Sha1),
        Sha1Method::Create => Op::Create(HashAlgo::Sha1),
        Sha1Method::ComputeHash => Op::ComputeHash,
    })
}

pub(super) fn md5(m: Md5Method) -> Option<Op> {
    Some(match m {
        Md5Method::HashData => Op::HashData(HashAlgo::Md5),
        Md5Method::Create => Op::Create(HashAlgo::Md5),
        Md5Method::ComputeHash => Op::ComputeHash,
    })
}

pub(super) fn hash_algorithm(m: HashAlgorithmMethod) -> Option<Op> {
    match m {
        HashAlgorithmMethod::ComputeHash => Some(Op::ComputeHash),
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        // `Algo.HashData(bytes)`: static, one argument.
        Op::HashData(algo) => {
            let bytes = array_bytes(&emu.pop())?;
            emu.push(bytes_to_array(&algo.digest(&bytes)));
        }
        // `Algo.Create()`: static, no arguments; push the modeled instance.
        Op::Create(algo) => {
            emu.push(Value::Native(Native::new(HashObject { algo })));
        }
        // `hash.ComputeHash(bytes)`: pop the buffer and the receiver; the
        // receiver carries which algorithm (set at `Create`).
        Op::ComputeHash => {
            let bytes = array_bytes(&emu.pop())?;
            let algo = emu.pop().as_native()?.with::<HashObject, _>(|h| h.algo)?;
            emu.push(bytes_to_array(&algo.digest(&bytes)));
        }
    }
    Some(())
}

/// The low byte of each element of a byte-array value.
fn array_bytes(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Array(a) => Some(
            a.borrow()
                .iter()
                .map(|v| v.as_i32().unwrap_or(0) as u8)
                .collect(),
        ),
        _ => None,
    }
}

/// A `byte[]` [`Value`] from raw bytes (one `I32` element per byte).
fn bytes_to_array(bytes: &[u8]) -> Value {
    Value::Array(std::rc::Rc::new(std::cell::RefCell::new(
        bytes.iter().map(|&b| Value::I32(b as i32)).collect(),
    )))
}
