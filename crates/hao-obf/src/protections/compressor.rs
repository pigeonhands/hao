//! The compressor protection: a whole-assembly packer.
//!
//! The real (already-obfuscated) module is serialized, raw-DEFLATE compressed
//! and embedded as a manifest resource inside a tiny *stub* assembly. The
//! stub's entry point decompresses the resource at startup, `Assembly.Load`s
//! the inner image and invokes its original entry point. The original types,
//! methods and metadata no longer sit in the shipped file — only the packed
//! blob and the loader remain.
//!
//! Opt-in (not in [`all`](crate::Obfuscator::all)): it rewrites the whole
//! module into a loader stub, so it runs last and only when explicitly named.
//! A library (no [`entry_point`](hao::Module::entry_point)) is left untouched —
//! there is nothing to invoke.
//!
//! v1 is compression only: there is no encryption layer over the blob yet (a
//! documented follow-up). Exit-code propagation is also deferred — the stub is
//! a `static void Main(string[])` that ignores the inner entry point's return.

use std::io::Write;

use flate2::write::DeflateEncoder;
use flate2::Compression;

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::well_known::{
    MemoryStreamMethod, StreamMethod, SystemIoType, SystemReflectionType, SystemType,
};
use hao::prelude::*;

/// Microsoft's public-key token (`b03f5f7f11d50a3a`), shared by the .NET
/// reference assemblies the loader references by name.
const MICROSOFT_TOKEN: [u8; 8] = [0xb0, 0x3f, 0x5f, 0x7f, 0x11, 0xd5, 0x0a, 0x3a];

/// The manifest-resource name the packed image is stored under and the loader
/// reads back.
const RESOURCE_NAME: &str = "payload";

/// The whole-assembly compressor/packer protection.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Compressor {}

impl Compressor {
    /// A compressor protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for Compressor {
    fn name(&self) -> &str {
        "compressor"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        // A library has nothing to invoke after loading — leave it untouched.
        if cx.module.entry_point.is_none() {
            return Ok(());
        }

        // Capture the identity of the inner assembly, then serialize it (with
        // every prior protection already applied) to the bytes we will pack.
        let assembly_name = inner_assembly_name(cx.module);
        let runtime = target_runtime_of(cx.module);
        let payload = cx.module.write()?;
        let compressed = raw_deflate(&payload)?;

        // Build a fresh console stub that carries the packed image and loads it.
        let mut stub = Module::new(&assembly_name, ModuleKind::Console, runtime);
        stub.add_embedded_resource(RESOURCE_NAME, ManifestResourceFlags::Public, compressed);
        build_loader(&mut stub)?;

        *cx.module = stub;
        cx.report_count(1, "assembly packed");
        Ok(())
    }
}

/// The inner module's assembly name (without extension), used to name the stub
/// so the packed file keeps the original identity. Falls back to the module's
/// file name stem for a bare netmodule.
fn inner_assembly_name(module: &Module) -> String {
    if let Some(assembly) = &module.assembly {
        return assembly.get().name.clone();
    }
    let name = module.name();
    name.rsplit_once('.')
        .map(|(stem, _)| stem.to_string())
        .unwrap_or(name)
}

/// Reconstructs the [`TargetRuntime`] of `module` from its core-library
/// reference, so the stub targets the same runtime as the packed image.
fn target_runtime_of(module: &Module) -> TargetRuntime {
    let Some(corlib) = module.corlib() else {
        return TargetRuntime::NetCore(9);
    };
    let corlib = corlib.get();
    let major = corlib.version.major;
    match corlib.name.as_str() {
        "System.Private.CoreLib" => TargetRuntime::NetCoreImplementation(major),
        "mscorlib" => TargetRuntime::NetFramework,
        // "System.Runtime" and anything else: treat as modern .NET (Core).
        _ => TargetRuntime::NetCore(major),
    }
}

/// Raw DEFLATE (no zlib/gzip framing), matching .NET's `DeflateStream`.
fn raw_deflate(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(data)?;
    Ok(encoder.finish()?)
}

/// Builds the `Loader` type with a `static void Main(string[])` that mirrors the
/// validated C# stub and sets it as `module`'s entry point:
///
/// ```text
/// var self = Assembly.GetExecutingAssembly();
/// var rs = self.GetManifestResourceStream("payload");
/// var ds = new DeflateStream(rs, CompressionMode.Decompress);
/// var ms = new MemoryStream();
/// ds.CopyTo(ms);
/// var asm = Assembly.Load(ms.ToArray());
/// var ep = asm.EntryPoint;
/// object[] a = ep.GetParameters().Length == 0 ? null : new object[] { args };
/// ep.Invoke(null, a);
/// ```
fn build_loader(module: &mut Module) -> Result<()> {
    let object = module.corlib_type(SystemType::Object)?;
    let major = module.corlib().map(|c| c.get().version.major).unwrap_or(9);

    // Types from the well-known catalog.
    let assembly_ty = module.import_well_known_type(SystemReflectionType::Assembly)?;
    let method_info_ty = module.import_well_known_type(SystemReflectionType::MethodInfo)?;
    let method_base_ty = module.import_well_known_type(SystemReflectionType::MethodBase)?;
    let parameter_info_ty = module.import_well_known_type(SystemReflectionType::ParameterInfo)?;
    let stream_ty = module.import_well_known_type(SystemIoType::Stream)?;
    let memory_stream_ty = module.import_well_known_type(SystemIoType::MemoryStream)?;

    // `System.IO.Compression.{DeflateStream, CompressionMode}` aren't in the
    // catalog — reference the assembly and import the types by name.
    module.add_assembly_ref((
        "System.IO.Compression",
        Version {
            major,
            ..Default::default()
        },
        &MICROSOFT_TOKEN[..],
    ));
    let deflate_ty = module.import_type_from(
        "System.IO.Compression",
        ("System.IO.Compression", "DeflateStream"),
    )?;
    let compression_mode_ty = module.import_type_from(
        "System.IO.Compression",
        ("System.IO.Compression", "CompressionMode"),
    )?;

    // Signatures used below.
    let assembly_sig = TypeSig::class(assembly_ty.clone());
    let method_info_sig = TypeSig::class(method_info_ty.clone());
    let stream_sig = TypeSig::class(stream_ty.clone());
    let memory_stream_sig = TypeSig::class(memory_stream_ty);
    let byte_array = TypeSig::sz_array(TypeSig::U1);
    let object_array = TypeSig::sz_array(TypeSig::OBJECT);
    let parameter_info_array = TypeSig::sz_array(TypeSig::class(parameter_info_ty));

    // Methods.
    let get_executing = module.import_method_on(
        &assembly_ty,
        "GetExecutingAssembly",
        MethodSig::new_static(assembly_sig.clone(), vec![]),
    )?;
    let get_resource_stream = module.import_method_on(
        &assembly_ty,
        "GetManifestResourceStream",
        MethodSig::new_instance(stream_sig.clone(), vec![TypeSig::STRING]),
    )?;
    let assembly_load = module.import_method_on(
        &assembly_ty,
        "Load",
        MethodSig::new_static(assembly_sig.clone(), vec![byte_array]),
    )?;
    let get_entry_point = module.import_method_on(
        &assembly_ty,
        "get_EntryPoint",
        MethodSig::new_instance(method_info_sig.clone(), vec![]),
    )?;
    let deflate_ctor = module.import_method_on(
        &deflate_ty,
        ".ctor",
        MethodSig::new_instance(
            TypeSig::VOID,
            vec![stream_sig.clone(), TypeSig::value_type(compression_mode_ty)],
        ),
    )?;
    let memory_stream_ctor = module.import_well_known_method(MemoryStreamMethod::New)?;
    let copy_to = module.import_well_known_method(StreamMethod::CopyTo)?;
    let to_array = module.import_well_known_method(MemoryStreamMethod::ToArray)?;
    let get_parameters = module.import_method_on(
        &method_base_ty,
        "GetParameters",
        MethodSig::new_instance(parameter_info_array, vec![]),
    )?;
    let invoke = module.import_method_on(
        &method_base_ty,
        "Invoke",
        MethodSig::new_instance(TypeSig::OBJECT, vec![TypeSig::OBJECT, object_array.clone()]),
    )?;

    let object_token = object.clone();
    let body = Emitter::build(move |e| {
        let rs = e.declare_local(stream_sig.clone());
        let ds = e.declare_local(stream_sig.clone());
        let ms = e.declare_local(memory_stream_sig.clone());
        let asm = e.declare_local(assembly_sig.clone());
        let ep = e.declare_local(method_info_sig.clone());
        let args = e.declare_local(object_array.clone());

        // rs = Assembly.GetExecutingAssembly().GetManifestResourceStream("payload")
        e.emit(Instruction::call(get_executing.clone()));
        e.ldstr(RESOURCE_NAME);
        e.emit(Instruction::callvirt(get_resource_stream.clone()));
        e.stloc(rs);

        // ds = new DeflateStream(rs, CompressionMode.Decompress /* 0 */)
        e.ldloc(rs);
        e.ldc_i4(0);
        e.newobj(deflate_ctor.clone());
        e.stloc(ds);

        // ms = new MemoryStream()
        e.newobj(memory_stream_ctor.clone());
        e.stloc(ms);

        // ds.CopyTo(ms)
        e.ldloc(ds);
        e.ldloc(ms);
        e.emit(Instruction::callvirt(copy_to.clone()));

        // asm = Assembly.Load(ms.ToArray())
        e.ldloc(ms);
        e.emit(Instruction::callvirt(to_array.clone()));
        e.emit(Instruction::call(assembly_load.clone()));
        e.stloc(asm);

        // ep = asm.EntryPoint
        e.ldloc(asm);
        e.emit(Instruction::callvirt(get_entry_point.clone()));
        e.stloc(ep);

        // a = ep.GetParameters().Length == 0 ? null : new object[] { args }
        let has_params = e.label();
        let done = e.label();
        e.ldloc(ep);
        e.emit(Instruction::callvirt(get_parameters.clone()));
        e.op(OpCode::Ldlen).op(OpCode::Conv_I4);
        e.branch(OpCode::Brtrue, has_params);
        e.ldnull().stloc(args);
        e.branch(OpCode::Br, done);
        e.mark(has_params);
        e.ldc_i4(1).newarr(object_token.clone());
        e.dup().ldc_i4(0).ldarg(0).stelem_ref();
        e.stloc(args);
        e.mark(done);

        // ep.Invoke(null, a)
        e.ldloc(ep);
        e.ldnull();
        e.ldloc(args);
        e.emit(Instruction::callvirt(invoke.clone()));
        e.pop();

        e.ret();
    });

    let loader = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Loader",
        Some(object),
    ));
    let main = loader.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::sz_array(TypeSig::STRING)]),
        )
        .with_body(body),
    );
    module.entry_point = Some(main);
    Ok(())
}
