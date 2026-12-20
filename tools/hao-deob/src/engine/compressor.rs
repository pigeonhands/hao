//! Unpacker for hao-obf's whole-assembly compressor/packer.
//!
//! hao-obf's [`Compressor`] replaces the real assembly with a tiny *loader stub*:
//! a `Loader` type whose static `Main` reads an **encrypted**, raw-DEFLATE-
//! compressed manifest resource (`"payload"`), XOR-decrypts it with an LCG
//! keystream, decompresses it, `Assembly.Load`s the inner image and invokes its
//! original entry point. The shipped file carries only the packed blob and the
//! loader — the original types and metadata are gone.
//!
//! This pass reverses that transform statically, without running the stub:
//!
//! 1. [`recognize`] matches the loader by its *call sequence* (not exact IL
//!    offsets): a static entry point whose body calls
//!    `GetManifestResourceStream(<name>)`, constructs a `DeflateStream`, calls
//!    `Assembly.Load`, and `Invoke`s the loaded entry point. The string fed to
//!    `GetManifestResourceStream` is the packed resource name. It also tries to
//!    recover the keystream `key` from the loader's in-place decrypt loop, when
//!    the seed is a readable `ldc.i4` literal.
//! 2. [`unpack`] pulls those embedded bytes, **XOR-decrypts** them with the
//!    recovered `key` via the [`lcg_decrypt`] keystream ([`super::vm::isa`]'s own
//!    model of the format, no hao-obf dependency), then raw-INFLATEs the result
//!    (no zlib/gzip framing, matching .NET's `DeflateStream`), parses it as a
//!    [`Module`] and *replaces the current module with it*.
//!
//! **Best-effort.** hao-obf now emits the key as a value-preserving arithmetic
//! chain rather than a plaintext `ldc.i4`, so this static recovery no longer
//! reads it and the stub is left intact — the obfuscator and deobfuscator are
//! independent adversaries, and the packer is not shaped to be unpackable. When
//! the key *is* recovered, the inner module is the already-obfuscated assembly,
//! so the rest of the passes then run over the real code.

use std::io::Read;

use super::vm::isa::lcg_decrypt;
use flate2::read::DeflateDecoder;
use hao::dotnet::il::Const;

use crate::prelude::*;

/// The most bytes a packed payload may inflate to by default: far above any
/// real assembly, far below what a decompression bomb would allocate.
pub const DEFAULT_MAX_INFLATED_BYTES: usize = 512 << 20;

/// Repeatedly unpacks `module` in place while it is a loader stub, returning how
/// many layers were peeled (0 if it was never packed). A loop handles the
/// (unusual) case of an assembly packed more than once.
pub fn unpack_all(module: &mut Module) -> Result<usize> {
    unpack_all_with_limit(module, DEFAULT_MAX_INFLATED_BYTES)
}

/// [`unpack_all`], refusing a payload that inflates past `max_inflated_bytes`.
pub fn unpack_all_with_limit(module: &mut Module, max_inflated_bytes: usize) -> Result<usize> {
    let mut layers = 0;
    // A sane cap: a real packer nests once, if at all. The cap only guards
    // against a pathological self-referential chain.
    while layers < 16 && unpack_with_limit(module, max_inflated_bytes)? {
        layers += 1;
    }
    Ok(layers)
}

/// If `module` is a compressor loader stub, replaces it in place with the
/// recovered inner module and returns `true`; otherwise leaves it untouched and
/// returns `false`.
pub fn unpack(module: &mut Module) -> Result<bool> {
    unpack_with_limit(module, DEFAULT_MAX_INFLATED_BYTES)
}

/// [`unpack`], refusing a payload that inflates past `max_inflated_bytes`.
pub fn unpack_with_limit(module: &mut Module, max_inflated_bytes: usize) -> Result<bool> {
    let Some((resource_name, key)) = recognize(module) else {
        return Ok(false);
    };
    let Some(encrypted) = module.embedded_resource(&resource_name) else {
        return Ok(false);
    };
    // The payload is `encrypt(deflate(module))`: undo the XOR keystream with the
    // recovered key (shared with the encrypt side), then raw-inflate.
    let compressed = lcg_decrypt(&encrypted, key);
    let payload = raw_inflate(&compressed, max_inflated_bytes)?;
    let inner = Module::from_bytes(&payload)?;
    *module = inner;
    Ok(true)
}

/// Whether `module` is a compressor loader stub.
pub fn is_loader_stub(module: &Module) -> bool {
    recognize(module).is_some()
}

/// Recognizes the loader stub by the call sequence of its entry point and
/// returns the name of the manifest resource it unpacks together with the
/// keystream `key` the loader decrypts it with, or `None` if `module` is not a
/// packed stub.
///
/// Robust to renaming and IL layout: it keys off *what the entry point calls*,
/// in order, not on offsets or the `Loader`/`Main` identifiers. The resource
/// name is the last string pushed before the `GetManifestResourceStream` call;
/// the `key` comes from [`recover_key`] reading the decrypt loop's shape.
fn recognize(module: &Module) -> Option<(String, i32)> {
    let entry = module.entry_point.as_ref()?;
    let entry = entry.get();
    let body = entry.body.as_ref()?;

    let mut last_string: Option<String> = None;
    let mut resource_name: Option<String> = None;
    let mut got_resource = false;
    let mut got_deflate = false;
    let mut got_load = false;
    let mut got_invoke = false;

    for insn in &body.instructions {
        if let Operand::String(s) = &insn.operand {
            last_string = Some(s.clone());
        }
        let Some(callee) = insn.callee() else {
            continue;
        };
        let name = callee.name();
        match name.as_str() {
            "GetManifestResourceStream" => {
                got_resource = true;
                // The resource name is the string argument pushed before the
                // call: the most recent `ldstr` seen.
                resource_name = last_string.clone();
            }
            "Load" if callee_declared_on(callee, "System.Reflection.Assembly") => {
                got_load = true;
            }
            "Invoke" => {
                got_invoke = true;
            }
            _ => {}
        }
        if callee.is_ctor() && callee_type_named(callee, "DeflateStream") {
            got_deflate = true;
        }
    }

    if got_resource && got_deflate && got_load && got_invoke {
        // The payload is encrypted; the loader must carry a recoverable decrypt
        // key. (A stub without one is not a packed image this pass can reverse.)
        let key = recover_key(&body.instructions)?;
        Some((resource_name?, key))
    } else {
        None
    }
}

/// Recovers the LCG `key` the loader seeds its in-place decrypt loop with — the
/// exact IL shape the VM devirtualizer reads ([`vm`](super::vm)). The
/// loop masks the state local with `& 0xff`, so the `ldloc state` feeding that
/// `and` pins the state local; the key is the constant stored into it before the
/// loop (`ldc.i4 key; stloc state`).
fn recover_key(instrs: &[Instruction]) -> Option<i32> {
    let state = instrs.windows(3).find_map(|w| {
        (is_i4(&w[1], 0xff) && w[2].opcode == OpCode::And).then(|| loaded_local(&w[0]))?
    })?;
    instrs.windows(2).find_map(|w| {
        let k = match w[0].const_value() {
            Some(Const::I4(v)) => v,
            _ => return None,
        };
        (stored_local(&w[1]) == Some(state)).then_some(k)
    })
}

/// Whether `insn` is `ldc.i4 value`.
fn is_i4(insn: &Instruction, value: i32) -> bool {
    insn.const_value() == Some(Const::I4(value))
}

/// The local index an `ldloc`/`ldloc.s`/`ldloc.N` loads.
fn loaded_local(insn: &Instruction) -> Option<u16> {
    match insn.opcode {
        OpCode::Ldloc_0 => Some(0),
        OpCode::Ldloc_1 => Some(1),
        OpCode::Ldloc_2 => Some(2),
        OpCode::Ldloc_3 => Some(3),
        OpCode::Ldloc | OpCode::Ldloc_S => match insn.operand {
            Operand::Local(i) => Some(i),
            _ => None,
        },
        _ => None,
    }
}

/// The local index a `stloc`/`stloc.s`/`stloc.N` stores into.
fn stored_local(insn: &Instruction) -> Option<u16> {
    match insn.opcode {
        OpCode::Stloc_0 => Some(0),
        OpCode::Stloc_1 => Some(1),
        OpCode::Stloc_2 => Some(2),
        OpCode::Stloc_3 => Some(3),
        OpCode::Stloc | OpCode::Stloc_S => match insn.operand {
            Operand::Local(i) => Some(i),
            _ => None,
        },
        _ => None,
    }
}

/// Whether the callee's declaring type has the given full name
/// (`Namespace.Name`).
fn callee_declared_on(callee: &MemberToken, full_name: &str) -> bool {
    callee
        .declaring_type()
        .is_some_and(|d| d.full_name() == full_name)
}

/// Whether the callee's declaring type has the given simple name (namespace
/// insensitive) — e.g. `DeflateStream`, wherever the loader referenced it from.
fn callee_type_named(callee: &MemberToken, name: &str) -> bool {
    callee.declaring_type().is_some_and(|d| d.name() == name)
}

/// Raw INFLATE (no zlib/gzip framing, wbits -15), the inverse of hao-obf's
/// `flate2::write::DeflateEncoder` and of .NET's `DeflateStream`. Fails rather
/// than produce more than `max_bytes`.
fn raw_inflate(data: &[u8], max_bytes: usize) -> Result<Vec<u8>> {
    let mut decoder = DeflateDecoder::new(data).take(max_bytes as u64 + 1);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|e| Error::Deob(format!("compressor: raw inflate failed: {e}")))?;
    if out.len() > max_bytes {
        return Err(Error::Deob(format!(
            "compressor: payload inflates past {max_bytes} bytes"
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::*;

    #[test]
    fn plain_module_is_not_a_loader_stub() {
        // A bare module with no entry point, and one with an unrelated entry
        // point, are not mistaken for a loader stub.
        let empty = Module::new("Clean", ModuleKind::Dll, TargetRuntime::NetCore(9));
        assert!(!is_loader_stub(&empty));
        let mut empty = empty;
        assert!(!unpack(&mut empty).unwrap());
    }

    #[test]
    fn raw_inflate_reverses_raw_deflate() {
        use std::io::Write;
        let original = b"the packed inner assembly bytes".repeat(8);
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        enc.write_all(&original).unwrap();
        let compressed = enc.finish().unwrap();
        assert_eq!(
            raw_inflate(&compressed, DEFAULT_MAX_INFLATED_BYTES).unwrap(),
            original
        );
    }

    #[test]
    fn inflating_past_the_limit_fails() {
        use std::io::Write;
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        enc.write_all(&vec![0u8; 1 << 20]).unwrap();
        let compressed = enc.finish().unwrap();
        assert!(raw_inflate(&compressed, 1 << 16).is_err());
        assert_eq!(raw_inflate(&compressed, 1 << 20).unwrap().len(), 1 << 20);
    }
}
