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
//! The packed payload is encrypted: after deflating, the bytes are XOR'd with an
//! LCG keystream seeded by a fresh per-build 32-bit key (the same keystream the
//! VM protection uses for its bytecode blob — [`interp_emit::encrypt_blob`]), so
//! the embedded `"payload"` resource is not a valid DEFLATE stream on its own.
//! The key is embedded as an `ldc.i4` constant in the loader, which decrypts the
//! resource bytes with that keystream before `DeflateStream`. The stub is a
//! `static int Main(string[])` that propagates the inner entry point's exit code
//! (its `int` return, else 0).

use std::io::Write;

use flate2::write::DeflateEncoder;
use flate2::Compression;

use crate::pipeline::{Context, Protection};
use crate::protections::vm::interp_emit;
use crate::Result;
use hao::prelude::well_known::{
    MemoryStreamMethod, StreamMethod, SystemIoType, SystemReflectionType,
    SystemRuntimeCompilerServicesType, SystemType,
};
use hao::prelude::*;

/// The ECMA public-key token (`b77a5c561934e089`) that .NET Framework's
/// `System.dll` (where `DeflateStream`/`CompressionMode` live) is signed with —
/// not Microsoft's token used by the .NET (Core) `System.IO.Compression`.
const ECMA_TOKEN: [u8; 8] = [0xb7, 0x7a, 0x5c, 0x56, 0x19, 0x34, 0xe0, 0x89];

/// The manifest-resource name the packed image is stored under and the loader
/// reads back.
const RESOURCE_NAME: &str = "payload";

/// The attribute that suppresses `ildasm`, stamped on the shipped stub.
const SUPPRESS_ILDASM: &str = "SuppressIldasmAttribute";

/// The type the [`integrity`](super::integrity) pass injects (namespace, name).
/// Its presence marks a module whose `<Module>` cctor does a self-file hash
/// check that cannot survive being packed and loaded from memory.
const INTEGRITY_MARKER: (&str, &str) = ("", "HaoIntegrity");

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

        // The integrity pass injects a `<Module>` cctor that reads the running
        // assembly's own file via `Assembly.Location`. A packed inner module is
        // loaded with `Assembly.Load(byte[])`, whose `Location` is `""`, so that
        // check throws `ArgumentException` at launch. Fail loudly rather than
        // emit a binary that crashes on startup.
        if cx.module.find_type(INTEGRITY_MARKER).is_some() {
            return Err(crate::Error::Protection(
                "compressor is incompatible with the integrity protection: the packed inner \
                 module is loaded from memory (Assembly.Load(byte[])), so its Location is empty \
                 and the integrity cctor throws at launch — enable at most one of them"
                    .into(),
            ));
        }

        // Capture the identity of the inner assembly, then serialize it (with
        // every prior protection already applied) to the bytes we will pack.
        let assembly_name = cx.module.assembly_name();
        let runtime = cx
            .module
            .target_runtime()
            .unwrap_or(TargetRuntime::NetCore(9));
        let kind = cx.module.kind();
        let identity = Identity::capture(cx.module);
        let payload = cx.module.write()?;
        let compressed = raw_deflate(&payload)?;

        // Encrypt the deflated payload with a fresh per-build LCG keystream so the
        // embedded resource is not a standalone DEFLATE stream. The loader carries
        // `key` and decrypts the bytes back before inflating.
        let key = cx.rng.stream(self.name()).next_u32() as i32;
        let encrypted = interp_emit::encrypt_blob(&compressed, key);

        // Build a fresh stub (preserving the original image kind/subsystem and
        // assembly identity) that carries the packed image and loads it.
        let mut stub = Module::new(&assembly_name, kind, runtime);
        stub.add_embedded_resource(RESOURCE_NAME, ManifestResourceFlags::Public, encrypted);
        build_loader(&mut stub, runtime, key)?;
        identity.apply(&mut stub);

        // Deep-import the inner module's assembly/module custom attributes onto
        // the stub before the swap drops the inner module (and its reference
        // tables the import reads).
        carry_attributes(&mut stub, cx.module)?;

        // The shipped stub is always marked anti-ILDasm: its loader IL would
        // otherwise be trivially disassemblable. On the inner module the flag
        // only ever rode in via the packed blob.
        suppress_ildasm(&mut stub)?;

        *cx.module = stub;
        cx.report_count(1, "assembly packed");
        Ok(())
    }
}

/// Raw DEFLATE (no zlib/gzip framing), matching .NET's `DeflateStream`.
fn raw_deflate(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(data)?;
    Ok(encoder.finish()?)
}

/// Deep-imports the inner module's assembly-level (`[assembly: ...]`) and
/// module-level (`[module: ...]`) custom attributes onto the freshly built
/// `stub`, so markers like `TargetFrameworkAttribute` survive the pack rather
/// than being left only inside the embedded blob.
///
/// Each attribute's constructor reference is rewritten through hao's
/// `import_foreign_*` family (pulling in its attribute type and assembly); the
/// encoded argument blob is copied verbatim. Must run while `inner` — the module
/// about to be replaced — is still alive, since the import reads its reference
/// tables (the inner [`Module`]'s `Drop` clears them on the swap).
fn carry_attributes(stub: &mut Module, inner: &Module) -> Result<()> {
    if let (Some(dest), Some(source)) = (stub.assembly.clone(), inner.assembly.clone()) {
        let attributes = source.get().custom_attributes.clone();
        for attribute in &attributes {
            let imported = stub.import_foreign_custom_attribute(attribute, inner)?;
            dest.get_mut().custom_attributes.push(imported);
        }
    }

    let dest = stub.module.clone();
    let attributes = inner.module.get().custom_attributes.clone();
    for attribute in &attributes {
        let imported = stub.import_foreign_custom_attribute(attribute, inner)?;
        dest.get_mut().custom_attributes.push(imported);
    }
    Ok(())
}

/// Stamps `System.Runtime.CompilerServices.SuppressIldasmAttribute` on the stub
/// assembly, deduped against any copy [`carry_attributes`] already brought over
/// from an inner module that had the anti-ILDasm protection applied.
fn suppress_ildasm(stub: &mut Module) -> Result<()> {
    let ctor = stub.corlib_attribute(SystemRuntimeCompilerServicesType::SuppressIldasmAttribute)?;
    let attribute = CustomAttribute::without_arguments(ctor);
    if let Some(assembly) = stub.assembly.clone() {
        let mut assembly = assembly.get_mut();
        let already = assembly
            .custom_attributes
            .iter()
            .any(|c| c.type_name().ends_with(SUPPRESS_ILDASM));
        if !already {
            assembly.custom_attributes.push(attribute);
        }
    }
    Ok(())
}

/// The inner assembly's identity, captured before packing so the stub presents
/// the same version/culture/strong-name key rather than repacking as a bare
/// `1.0.0.0`, culture-neutral assembly. (Custom attributes are carried
/// separately by [`carry_attributes`].)
#[derive(Default)]
struct Identity {
    version: Version,
    culture: String,
    flags: AssemblyFlags,
    public_key: Vec<u8>,
}

impl Identity {
    /// Captures `module`'s assembly identity.
    fn capture(module: &Module) -> Self {
        let Some(assembly) = &module.assembly else {
            return Identity::default();
        };
        let assembly = assembly.get();
        Identity {
            version: assembly.version,
            culture: assembly.culture.clone(),
            flags: assembly.flags,
            public_key: assembly.public_key.clone(),
        }
    }

    /// Stamps the captured identity onto the freshly built `stub`.
    fn apply(self, stub: &mut Module) {
        let Some(assembly) = &stub.assembly else {
            return;
        };
        let mut assembly = assembly.get_mut();
        assembly.version = self.version;
        assembly.culture = self.culture;
        assembly.flags = self.flags;
        // Carry the original public key so the identity (and its token) matches.
        // TODO: strong-name re-signing — the stub is not re-signed, so a
        // strong-named input yields a public key without a valid signature
        // (tolerated by .NET Core, which does not verify strong names).
        assembly.public_key = self.public_key;
    }
}

/// References the assembly that carries `DeflateStream`/`CompressionMode` for
/// `runtime` and imports both types (namespace `System.IO.Compression` either
/// way).
///
/// - .NET (Core): the facade assembly `System.IO.Compression`, signed with
///   Microsoft's token (via [`TargetRuntime::framework_token`]).
/// - .NET Framework: `System.dll` v4.0.0.0, signed with the ECMA token — the
///   Microsoft token would make the runtime fail to bind and throw `TypeLoad`
///   at startup.
///
/// No [`WellKnownModule`] carries `System.dll`, so the Framework reference is
/// built explicitly; `framework_token()` only ever yields the Microsoft token,
/// so it suits the Core path alone.
fn import_compression_types(
    module: &mut Module,
    runtime: TargetRuntime,
) -> Result<(TypeDefOrRef, TypeDefOrRef)> {
    let assembly = match runtime {
        TargetRuntime::NetFramework => {
            module.add_assembly_ref((
                "System",
                Version {
                    major: 4,
                    ..Default::default()
                },
                &ECMA_TOKEN[..],
            ));
            "System"
        }
        _ => {
            let major = module.corlib().map(|c| c.get().version.major).unwrap_or(9);
            let token = runtime.framework_token();
            module.add_assembly_ref((
                "System.IO.Compression",
                Version {
                    major,
                    ..Default::default()
                },
                &token[..],
            ));
            "System.IO.Compression"
        }
    };
    let deflate_ty =
        module.import_type_from(assembly, ("System.IO.Compression", "DeflateStream"))?;
    let compression_mode_ty =
        module.import_type_from(assembly, ("System.IO.Compression", "CompressionMode"))?;
    Ok((deflate_ty, compression_mode_ty))
}

/// Builds the `Loader` type with a `static int Main(string[])` that mirrors the
/// validated C# stub and sets it as `module`'s entry point:
///
/// ```text
/// var self = Assembly.GetExecutingAssembly();
/// var rs = self.GetManifestResourceStream("payload");
/// var tmp = new MemoryStream();
/// rs.CopyTo(tmp);
/// byte[] buf = tmp.ToArray();                 // encrypted(deflate(module))
/// uint state = (uint)key;
/// for (int i = 0; i < buf.Length; i++) {      // XOR-decrypt the keystream
///     buf[i] = (byte)(buf[i] ^ (byte)(state & 0xff));
///     state = state * A + C;
/// }
/// var ds = new DeflateStream(new MemoryStream(buf), CompressionMode.Decompress);
/// var ms = new MemoryStream();
/// ds.CopyTo(ms);
/// var asm = Assembly.Load(ms.ToArray());
/// var ep = asm.EntryPoint;
/// object[] a = ep.GetParameters().Length == 0 ? null : new object[] { args };
/// return ep.Invoke(null, a) is int code ? code : 0;
/// ```
///
/// `key` is the per-build keystream seed embedded as an `ldc.i4` constant; the
/// decrypt loop is the exact inverse of [`interp_emit::encrypt_blob`] and reuses
/// its LCG constants ([`interp_emit::LCG_A`]/[`interp_emit::LCG_C`]).
///
/// The `int` return propagates the inner entry point's own exit code: an
/// `int Main` boxes its result through `MethodInfo.Invoke`, while a `void Main`
/// (or a non-`int` return) yields `null` and the stub returns 0.
fn build_loader(module: &mut Module, runtime: TargetRuntime, key: i32) -> Result<()> {
    let object = module.corlib_type(SystemType::Object)?;
    let int32 = module.corlib_type(SystemType::Int32)?;

    // Types from the well-known catalog.
    let assembly_ty = module.import_well_known_type(SystemReflectionType::Assembly)?;
    let method_info_ty = module.import_well_known_type(SystemReflectionType::MethodInfo)?;
    let method_base_ty = module.import_well_known_type(SystemReflectionType::MethodBase)?;
    let parameter_info_ty = module.import_well_known_type(SystemReflectionType::ParameterInfo)?;
    let stream_ty = module.import_well_known_type(SystemIoType::Stream)?;
    let memory_stream_ty = module.import_well_known_type(SystemIoType::MemoryStream)?;

    // `DeflateStream`/`CompressionMode` aren't in the well-known catalog, and
    // they live in different assemblies per runtime, so reference the right one
    // and import the types by name.
    let (deflate_ty, compression_mode_ty) = import_compression_types(module, runtime)?;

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
        MethodSig::new_static(assembly_sig.clone(), vec![byte_array.clone()]),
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
    let memory_stream_from_bytes = module.import_well_known_method(MemoryStreamMethod::NewBytes)?;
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
    let int32_token = int32.clone();
    let body = Emitter::build(move |e| {
        let rs = e.declare_local(stream_sig.clone());
        let tmp = e.declare_local(memory_stream_sig.clone());
        let buf = e.declare_local(byte_array.clone());
        let ds = e.declare_local(stream_sig.clone());
        let ms = e.declare_local(memory_stream_sig.clone());
        let asm = e.declare_local(assembly_sig.clone());
        let ep = e.declare_local(method_info_sig.clone());
        let args = e.declare_local(object_array.clone());
        let state = e.declare_local(TypeSig::INT32);
        let di = e.declare_local(TypeSig::INT32);

        // rs = Assembly.GetExecutingAssembly().GetManifestResourceStream("payload")
        e.emit(Instruction::call(get_executing.clone()));
        e.ldstr(RESOURCE_NAME);
        e.emit(Instruction::callvirt(get_resource_stream.clone()));
        e.stloc(rs);

        // buf = read the resource fully: tmp = new MemoryStream(); rs.CopyTo(tmp);
        // buf = tmp.ToArray();  (the encrypted deflate bytes)
        e.newobj(memory_stream_ctor.clone());
        e.stloc(tmp);
        e.ldloc(rs);
        e.ldloc(tmp);
        e.emit(Instruction::callvirt(copy_to.clone()));
        e.ldloc(tmp);
        e.emit(Instruction::callvirt(to_array.clone()));
        e.stloc(buf);

        // Decrypt buf in place with the LCG keystream seeded by `key` — the exact
        // inverse of `interp_emit::encrypt_blob`:
        //   state = key;
        //   for (di = 0; di < buf.Length; di++) {
        //       buf[di] = (byte)(buf[di] ^ (state & 0xff));
        //       state = state * A + C;
        //   }
        e.ldc_i4(key).stloc(state);
        e.ldc_i4(0).stloc(di);
        let top = e.label();
        let done = e.label();
        e.mark(top);
        e.ldloc(di)
            .ldloc(buf)
            .op(OpCode::Ldlen)
            .op(OpCode::Conv_I4)
            .branch(OpCode::Bge, done);
        // buf[di] = (buf[di] ^ (state & 0xff))
        e.ldloc(buf).ldloc(di); // array, index
        e.ldloc(buf).ldloc(di).op(OpCode::Ldelem_U1); // buf[di]
        e.ldloc(state).ldc_i4(0xff).op(OpCode::And);
        e.op(OpCode::Xor).op(OpCode::Conv_U1).op(OpCode::Stelem_I1);
        // state = state * A + C
        e.ldloc(state)
            .ldc_i4(interp_emit::LCG_A)
            .op(OpCode::Mul)
            .ldc_i4(interp_emit::LCG_C)
            .op(OpCode::Add)
            .stloc(state);
        e.ldloc(di).ldc_i4(1).op(OpCode::Add).stloc(di);
        e.branch(OpCode::Br, top);
        e.mark(done);

        // ds = new DeflateStream(new MemoryStream(buf), CompressionMode.Decompress /* 0 */)
        e.ldloc(buf);
        e.newobj(memory_stream_from_bytes.clone());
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

        // return ep.Invoke(null, a) is int code ? code : 0;
        let is_int = e.label();
        e.ldloc(ep);
        e.ldnull();
        e.ldloc(args);
        e.emit(Instruction::callvirt(invoke.clone()));
        e.isinst(int32_token.clone());
        e.dup();
        e.branch(OpCode::Brtrue, is_int);
        // Not an int (void entry / non-int return): drop the null, return 0.
        e.pop();
        e.ldc_i4(0);
        e.ret();
        // Boxed int: unbox to its value and return it as the exit code.
        e.mark(is_int);
        e.unbox_any(int32_token.clone());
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
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::sz_array(TypeSig::STRING)]),
        )
        .with_body(body),
    );
    module.entry_point = Some(main);
    Ok(())
}
