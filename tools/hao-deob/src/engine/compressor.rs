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
use super::vm::{loaded_local, stored_local};
use flate2::read::DeflateDecoder;
use hao::dotnet::il::Const;
use hao::prelude::well_known::{SystemReflectionType, WellKnown};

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
        let on_assembly = declared_on(callee, SystemReflectionType::Assembly);
        match name.as_str() {
            "GetManifestResourceStream" if on_assembly => {
                got_resource = true;
                // The resource name is the string argument pushed before the
                // call: the most recent `ldstr` seen.
                resource_name = last_string.clone();
            }
            "Load" if on_assembly => {
                got_load = true;
            }
            "Invoke"
                if declared_on(callee, SystemReflectionType::MethodBase)
                    || declared_on(callee, SystemReflectionType::MethodInfo)
                    || declared_on(callee, SystemReflectionType::ConstructorInfo) =>
            {
                got_invoke = true;
            }
            _ => {}
        }
        // By simple name: on .NET Framework the type lives in `System.dll`,
        // which isn't a well-known module, so the catalog can't place it.
        if callee.is_ctor()
            && callee
                .declaring_type()
                .is_some_and(|d| d.name() == "DeflateStream")
        {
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

/// Whether the callee is declared on the well-known type `ty`, by any of its
/// overloads and wherever the stub referenced the type from.
fn declared_on(callee: &MemberToken, ty: impl Into<WellKnown>) -> bool {
    callee.declaring_type().and_then(|t| t.well_known()) == Some(ty.into())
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

    /// The loader's call sequence over references a stub really makes: the
    /// reflection types from the core library, `DeflateStream` from `System`.
    fn loader_stub(runtime: TargetRuntime, invoke_on: SystemReflectionType) -> Module {
        use hao::prelude::well_known::SystemType;
        let mut module = Module::new("Stub", ModuleKind::Console, runtime);
        let compression = match runtime {
            TargetRuntime::NetFramework => "System",
            _ => "System.IO.Compression",
        };
        module.add_assembly_ref((
            compression,
            Version {
                major: 4,
                ..Default::default()
            },
        ));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let assembly = module.corlib_type(SystemReflectionType::Assembly).unwrap();
        let invoke_type = module.corlib_type(invoke_on).unwrap();
        let stream = module.corlib_type(("System.IO", "Stream")).unwrap();
        let deflate = module
            .import_type_from(compression, ("System.IO.Compression", "DeflateStream"))
            .unwrap();
        let get_resource = module
            .import_method_on(
                &assembly,
                "GetManifestResourceStream",
                MethodSig::new_instance(TypeSig::class(stream.clone()), vec![TypeSig::STRING]),
            )
            .unwrap();
        let deflate_ctor = module
            .import_method_on(
                &deflate,
                ".ctor",
                MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::class(stream)]),
            )
            .unwrap();
        let load = module
            .import_method_on(
                &assembly,
                "Load",
                MethodSig::new_static(
                    TypeSig::class(assembly.clone()),
                    vec![TypeSig::sz_array(TypeSig::BYTE)],
                ),
            )
            .unwrap();
        let invoke = module
            .import_method_on(
                &invoke_type,
                "Invoke",
                MethodSig::new_instance(
                    TypeSig::OBJECT,
                    vec![TypeSig::OBJECT, TypeSig::sz_array(TypeSig::OBJECT)],
                ),
            )
            .unwrap();
        let body = hao::dotnet::il::Emitter::build(|e| {
            let state = e.declare_local(TypeSig::INT32);
            e.ldc_i4(0x1234).stloc(state);
            e.ldloc(state).ldc_i4(0xff).op(OpCode::And).op(OpCode::Pop);
            e.op(OpCode::Ldnull).ldstr("payload");
            e.emit(Instruction::new(
                OpCode::Callvirt,
                Operand::Token(get_resource),
            ));
            e.emit(Instruction::new(
                OpCode::Newobj,
                Operand::Token(deflate_ctor),
            ));
            e.op(OpCode::Pop).op(OpCode::Ldnull);
            e.emit(Instruction::new(OpCode::Call, Operand::Token(load)));
            e.op(OpCode::Ldnull).op(OpCode::Ldnull);
            e.emit(Instruction::new(OpCode::Callvirt, Operand::Token(invoke)));
            e.op(OpCode::Pop).ret();
        });
        let program = module.add_static_class("", "Program").unwrap();
        let _ = object;
        let main = program.add_method(
            Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![]))
                .with_body(body),
        );
        module.entry_point = Some(main);
        module
    }

    #[test]
    fn loader_stub_is_recognized_by_its_call_sequence() {
        for runtime in [TargetRuntime::NetCore(9), TargetRuntime::NetFramework] {
            for invoke_on in [
                SystemReflectionType::MethodBase,
                SystemReflectionType::MethodInfo,
            ] {
                let stub = loader_stub(runtime, invoke_on);
                assert_eq!(
                    recognize(&stub),
                    Some(("payload".to_owned(), 0x1234)),
                    "{runtime:?}, Invoke on {invoke_on:?}"
                );
            }
        }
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
