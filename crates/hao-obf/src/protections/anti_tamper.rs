//! The anti-tamper protection (cross-platform tamper detection).
//!
//! A FNV-1a-64 hash of the written image is appended as an 8-byte trailer (bytes
//! past the last section, which the CLR loader ignores). An injected check runs
//! from the module constructor: it reads the assembly's own file, hashes all but
//! the trailer, and exits if the hash does not match. Pure managed BCL
//! (`File.ReadAllBytes`, `BitConverter`), so it works on Linux and Windows
//! alike — no `VirtualProtect`/image-base tricks.
//!
//! This detects modification; it is not cryptographic (FNV is unkeyed, so a
//! determined attacker can recompute it). RSA-signed integrity is a follow-up.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::dotnet::WriterHook;
use hao::prelude::well_known::{
    AssemblyMethod, BitConverterMethod, EnvironmentMethod, FileMethod, StringMethod,
    SystemReflectionType, SystemType,
};
use hao::prelude::*;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a-64 over `bytes`.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = FNV_OFFSET;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

/// The anti-tamper protection.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct AntiTamper {}

impl AntiTamper {
    /// An anti-tamper protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

/// Appends the FNV-1a-64 of the image as an 8-byte little-endian trailer.
#[derive(Debug, Default)]
struct TrailerHook;

impl WriterHook for TrailerHook {
    fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> hao::error::Result<()> {
        let hash = fnv1a64(bytes);
        bytes.extend_from_slice(&hash.to_le_bytes());
        Ok(())
    }
}

impl Protection for AntiTamper {
    fn name(&self) -> &str {
        "anti-tamper"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let verify = inject_verify(cx.module)?;
        crate::protections::inject_module_cctor_call(cx.module, verify);
        Ok(())
    }

    fn writer_hook(&self) -> Option<Box<dyn WriterHook>> {
        Some(Box::new(TrailerHook))
    }
}

/// Injects `HaoIntegrity.Verify()`: read the assembly file, FNV-1a-64 all but
/// the 8-byte trailer, and `Environment.Exit(0)` if it mismatches the trailer.
fn inject_verify(module: &mut Module) -> Result<Entry<Method>> {
    /// The trailer length (bytes of appended FNV-1a-64 hash).
    const TRAILER: i32 = 8;

    let bytes = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));
    let asm_ty = module.import_well_known_type(SystemReflectionType::Assembly)?;
    let exception = module.corlib_type(SystemType::Exception)?;

    let get_exec = module.import_well_known_method(AssemblyMethod::GetExecutingAssembly)?;
    let get_location = module.import_well_known_method(AssemblyMethod::GetLocation)?;
    let is_null = module.import_well_known_method(StringMethod::IsNullOrEmpty)?;
    let read_all = module.import_well_known_method(FileMethod::ReadAllBytes)?;
    let to_u64 = module.import_well_known_method(BitConverterMethod::ToUInt64)?;
    let exit = module.import_well_known_method(EnvironmentMethod::Exit)?;

    // `Fnv(data, trailer)` hashes `data[0 .. len - trailer]`; `ReadTrailer`
    // reads the stored hash from the last `trailer` bytes. Hand-emitted (loop /
    // offset arithmetic) so `Verify` reads as straight-line calls.
    let fnv_body = Emitter::build(move |e| {
        let h = e.declare_local(TypeSig::INT64);
        let i = e.declare_local(TypeSig::INT32);
        let top = e.label();
        let done = e.label();
        e.emit(Instruction::new(
            OpCode::Ldc_I8,
            Operand::Int64(FNV_OFFSET as i64),
        ));
        e.stloc(h).ldc_i4(0).stloc(i);
        e.mark(top);
        e.ldloc(i)
            .ldarg(0)
            .op(OpCode::Ldlen)
            .op(OpCode::Conv_I4)
            .ldarg(1)
            .op(OpCode::Sub);
        e.branch(OpCode::Bge, done);
        e.ldloc(h)
            .ldarg(0)
            .ldloc(i)
            .op(OpCode::Ldelem_U1)
            .op(OpCode::Conv_U8)
            .op(OpCode::Xor);
        e.emit(Instruction::new(
            OpCode::Ldc_I8,
            Operand::Int64(FNV_PRIME as i64),
        ));
        e.op(OpCode::Mul).stloc(h);
        e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
        e.branch(OpCode::Br, top);
        e.mark(done);
        e.ldloc(h).ret();
    });
    let read_trailer_body = {
        let to_u64 = to_u64.clone();
        Emitter::build(move |e| {
            e.ldarg(0);
            e.ldarg(0)
                .op(OpCode::Ldlen)
                .op(OpCode::Conv_I4)
                .ldarg(1)
                .op(OpCode::Sub);
            e.call(to_u64).ret();
        })
    };

    let class = hao::dotnet_class! { &mut *module =>
        static class "".HaoIntegrity {
            fn Fnv(data: { bytes.clone() }, trailer: i32) -> i64 = fnv_body;
            fn ReadTrailer(data: { bytes.clone() }, trailer: i32) -> i64 = read_trailer_body;
            fn Verify() -> () = managed {
                exception: exception,
                types {
                    Assembly: class(asm_ty),
                },
                methods {
                    get_exec: static get_exec,
                    get_loc: virtual get_location,
                    is_null: static is_null,
                    read_all: static read_all,
                    fnv: static Fnv,
                    read_trailer: static ReadTrailer,
                    exit: static exit,
                },
                result: (),
                body {
                    let asm: Assembly = get_exec();
                    let loc: string = asm.get_loc();
                    if is_null(loc) { return; }
                    let data: bytes = read_all(loc);
                    let h: i64 = fnv(data, const TRAILER);
                    let stored: i64 = read_trailer(data, const TRAILER);
                    if h == stored { return; }
                    exit(const 0);
                },
                catch |e| {
                    // A short/unreadable file throws: fail closed, don't swallow.
                    e.pop();
                    e.ldc_i4(0);
                    exit.emit_call(e);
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
