//! Unpacker for whole-assembly packers that ship a *loader stub*.
//!
//! A packed assembly holds only a loader and an encrypted, raw-DEFLATE-
//! compressed manifest resource. The loader's entry point reads the resource,
//! XOR-decrypts it with an LCG keystream, decompresses it, `Assembly.Load`s
//! the inner image and invokes its entry point. The original types and
//! metadata exist only inside the resource.
//!
//! This pass reverses that statically, without running the stub:
//!
//! 1. `recognize` matches the loader by what its entry point calls, in any
//!    layout: `Assembly.GetManifestResourceStream(<name>)`, a `DeflateStream`
//!    constructor, `Assembly.Load` and an `Invoke` of the loaded entry point.
//!    The string fed to `GetManifestResourceStream` names the packed
//!    resource. The keystream is read from the loader's decrypt loop
//!    (`recover_lcg`) when its seed is a literal.
//! 2. [`unpack_with_limit`] decrypts those bytes, raw-INFLATEs the result (no
//!    zlib/gzip framing, as `DeflateStream` reads it), parses it as a
//!    [`Module`] and replaces the current module with it.
//!
//! **Best-effort.** A loader that computes its key some other way isn't
//! recognised and is left intact. A module that only looks like a loader, or
//! whose payload doesn't decrypt, inflate and parse with the recovered key, is
//! left intact as well ([`UnpackOutcome::Unreadable`]): nothing was unpacked,
//! and the rest of the module can still be worked on.

use std::io::Read;

use flate2::read::DeflateDecoder;
use hao::prelude::well_known::{SystemIoCompressionType, SystemReflectionType, WellKnown};

use crate::engine::keystream::{recover_lcg, Lcg};
use crate::prelude::*;

/// The most bytes a packed payload may inflate to by default: far above any
/// real assembly, far below what a decompression bomb would allocate.
pub const DEFAULT_MAX_INFLATED_BYTES: usize = 512 << 20;

/// The most layers [`unpack_all_with_limit`] peels: a real packer nests once,
/// if at all, and a self-referential chain must end.
const MAX_LAYERS: usize = 16;

/// What one attempt to unpack a module did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnpackOutcome {
    /// The module is not a loader stub; it was left as it is.
    NotPacked,
    /// The module was a loader stub and has been replaced by the module it
    /// carried.
    Unpacked,
    /// The module has a loader stub's shape, but its payload could not be
    /// recovered; it was left as it is.
    Unreadable {
        /// Why: the resource is missing, doesn't inflate, inflates past the
        /// limit, or isn't a module.
        reason: String,
    },
}

impl UnpackOutcome {
    /// Whether the module was unpacked, or [`Error::Unpack`]
    /// for a loader stub whose payload could not be recovered.
    ///
    /// ```
    /// use hao::prelude::*;
    /// use hao_deob::engine::compressor::unpack_with_limit;
    ///
    /// let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let unpacked = unpack_with_limit(&mut module, 1 << 20).into_result()?;
    /// assert!(!unpacked, "not a loader stub");
    /// # Ok::<(), hao_deob::Error>(())
    /// ```
    pub fn into_result(self) -> crate::Result<bool> {
        match self {
            UnpackOutcome::NotPacked => Ok(false),
            UnpackOutcome::Unpacked => Ok(true),
            UnpackOutcome::Unreadable { reason } => Err(crate::Error::Unpack { reason }),
        }
    }
}

/// What [`unpack_all_with_limit`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnpackReport {
    /// How many layers were peeled; 0 if the module was never packed.
    pub layers: usize,
    /// Why unpacking stopped at a module that still has a loader stub's
    /// shape, if it did ([`UnpackOutcome::Unreadable`]).
    pub unreadable: Option<String>,
}

/// Repeatedly unpacks `module` in place while it is a loader stub, returning how
/// many layers were peeled (0 if it was never packed). A loop handles the
/// (unusual) case of an assembly packed more than once.
pub fn unpack_all(module: &mut Module) -> usize {
    unpack_all_with_limit(module, DEFAULT_MAX_INFLATED_BYTES).layers
}

/// [`unpack_all`], refusing a payload that inflates past `max_inflated_bytes`
/// and reporting a stub it could not unpack.
pub fn unpack_all_with_limit(module: &mut Module, max_inflated_bytes: usize) -> UnpackReport {
    let mut report = UnpackReport::default();
    while report.layers < MAX_LAYERS {
        match unpack_with_limit(module, max_inflated_bytes) {
            UnpackOutcome::Unpacked => report.layers += 1,
            UnpackOutcome::NotPacked => break,
            UnpackOutcome::Unreadable { reason } => {
                report.unreadable = Some(reason);
                break;
            }
        }
    }
    report
}

/// If `module` is a loader stub whose payload can be recovered, replaces it in
/// place with the inner module and returns `true`; otherwise leaves it
/// untouched and returns `false`.
pub fn unpack(module: &mut Module) -> bool {
    unpack_with_limit(module, DEFAULT_MAX_INFLATED_BYTES) == UnpackOutcome::Unpacked
}

/// [`unpack`], refusing a payload that inflates past `max_inflated_bytes` and
/// saying why a stub was left as it is.
pub fn unpack_with_limit(module: &mut Module, max_inflated_bytes: usize) -> UnpackOutcome {
    let Some((resource_name, keystream)) = recognize(module) else {
        return UnpackOutcome::NotPacked;
    };
    let recovered = module
        .embedded_resource(&resource_name)
        .ok_or_else(|| format!("no embedded resource named {resource_name:?}"))
        // The payload is `encrypt(deflate(module))`.
        .and_then(|encrypted| raw_inflate(&keystream.decrypt(&encrypted), max_inflated_bytes))
        .and_then(|payload| {
            Module::from_bytes(&payload)
                .map_err(|error| format!("payload is not a module: {error}"))
        });
    match recovered {
        Ok(inner) => {
            *module = inner;
            UnpackOutcome::Unpacked
        }
        Err(reason) => UnpackOutcome::Unreadable { reason },
    }
}

/// Whether `module` has a loader stub's shape.
pub fn is_loader_stub(module: &Module) -> bool {
    recognize(module).is_some()
}

/// Recognizes the loader stub by the calls its entry point makes and returns
/// the name of the manifest resource it unpacks with the keystream it decrypts
/// it with, or `None` if `module` is not a packed stub.
///
/// Only what the entry point calls counts, not offsets or the loader's own
/// identifiers; the callees are runtime library members, which a packer can't
/// rename. The resource name is the last string pushed before the
/// `GetManifestResourceStream` call.
fn recognize(module: &Module) -> Option<(String, Lcg)> {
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
        let on_assembly = declared_on(callee, SystemReflectionType::Assembly);
        if on_assembly && callee.name_is("GetManifestResourceStream") {
            got_resource = true;
            resource_name = last_string.clone();
        } else if on_assembly && callee.name_is("Load") {
            got_load = true;
        } else if callee.name_is("Invoke")
            && (declared_on(callee, SystemReflectionType::MethodBase)
                || declared_on(callee, SystemReflectionType::MethodInfo)
                || declared_on(callee, SystemReflectionType::ConstructorInfo))
        {
            got_invoke = true;
        } else if callee.is_ctor() && declared_on(callee, SystemIoCompressionType::DeflateStream) {
            got_deflate = true;
        }
    }

    if got_resource && got_deflate && got_load && got_invoke {
        // The payload is encrypted: without a readable keystream this is not
        // a stub the pass can reverse.
        Some((resource_name?, recover_lcg(&body.instructions)?))
    } else {
        None
    }
}

/// Whether the callee is declared on the well-known type `ty`, by any of its
/// overloads and wherever the stub referenced the type from.
fn declared_on(callee: &MemberToken, ty: impl Into<WellKnown>) -> bool {
    callee.declaring_type().and_then(|t| t.well_known()) == Some(ty.into())
}

/// Raw INFLATE (no zlib/gzip framing, wbits -15), as `DeflateStream` reads
/// it. Fails rather than produce more than `max_bytes`.
fn raw_inflate(data: &[u8], max_bytes: usize) -> std::result::Result<Vec<u8>, String> {
    let mut decoder = DeflateDecoder::new(data).take(max_bytes as u64 + 1);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|e| format!("raw inflate failed: {e}"))?;
    if out.len() > max_bytes {
        return Err(format!("payload inflates past {max_bytes} bytes"));
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use hao::prelude::*;

    #[test]
    fn plain_module_is_not_a_loader_stub() {
        // A bare module with no entry point, and one with an unrelated entry
        // point, are not mistaken for a loader stub.
        let empty = Module::new("Clean", ModuleKind::Dll, TargetRuntime::NetCore(9));
        assert!(!is_loader_stub(&empty));
        let mut empty = empty;
        assert!(!unpack(&mut empty));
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
                let (resource, keystream) = recognize(&stub)
                    .unwrap_or_else(|| panic!("{runtime:?}, Invoke on {invoke_on:?}"));
                assert_eq!((resource.as_str(), keystream.seed), ("payload", 0x1234));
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

    #[test]
    fn a_stub_whose_payload_does_not_inflate_is_left_alone() {
        let mut stub = loader_stub(TargetRuntime::NetCore(9), SystemReflectionType::MethodBase);
        let missing = unpack_with_limit(&mut stub, DEFAULT_MAX_INFLATED_BYTES);
        assert!(
            matches!(missing, UnpackOutcome::Unreadable { .. }),
            "{missing:?}"
        );

        stub.add_embedded_resource(
            "payload",
            ManifestResourceFlags::Private,
            b"not a deflate stream at all".to_vec(),
        );
        let report = unpack_all_with_limit(&mut stub, DEFAULT_MAX_INFLATED_BYTES);
        assert_eq!(report.layers, 0);
        assert!(report.unreadable.is_some());
        assert!(is_loader_stub(&stub), "the module is untouched");
        assert!(!unpack(&mut stub));
    }

    /// A loader stub whose payload is the module `inner_name`, packed the way
    /// the stub's own code unpacks it.
    pub(crate) fn packed_module(inner_name: &str) -> Module {
        use std::io::Write;
        let inner = Module::new(inner_name, ModuleKind::Dll, TargetRuntime::NetCore(9));
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(&inner.write().unwrap()).unwrap();
        let deflated = encoder.finish().unwrap();
        let mut stub = loader_stub(TargetRuntime::NetCore(9), SystemReflectionType::MethodBase);
        let (resource, keystream) = recognize(&stub).unwrap();
        stub.add_embedded_resource(
            resource,
            ManifestResourceFlags::Private,
            keystream.decrypt(&deflated),
        );
        stub
    }

    #[test]
    fn a_readable_payload_replaces_the_stub() {
        let mut module = packed_module("Inner");
        let capped = unpack_with_limit(&mut module, 16);
        assert!(
            matches!(capped, UnpackOutcome::Unreadable { .. }),
            "{capped:?}"
        );
        assert!(unpack_with_limit(&mut module, 16).into_result().is_err());
        assert!(is_loader_stub(&module), "left packed");
        assert!(unpack(&mut module));
        assert_eq!(module.module.get().name, "Inner.dll");
    }
}
