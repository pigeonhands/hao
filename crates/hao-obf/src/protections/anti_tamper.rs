//! The anti-tamper protection (cross-platform tamper detection).
//!
//! A FNV-1a-64 hash of the written image is appended as a self-describing frame
//! trailer (see [`trailer`](super::trailer)) past the last section, which the
//! CLR loader ignores. An injected check runs from the module constructor: it
//! reads the assembly's own file, locates its own frame, hashes the body before
//! it, and exits if the hash does not match. Pure managed BCL
//! (`File.ReadAllBytes`, `BitConverter`), so it works on Linux and Windows
//! alike — no `VirtualProtect`/image-base tricks.
//!
//! The frame format composes with [`Integrity`](super::integrity): enabling both
//! stacks two frames, and each verify peels the frames above its own, so neither
//! breaks the other (they also use distinct injected type names).
//!
//! This detects modification; it is not cryptographic (FNV is unkeyed, so a
//! determined attacker can recompute it). RSA-signed integrity is a follow-up.

use crate::pipeline::{Context, Protection};
use crate::protections::trailer::{self, MAGIC_ANTITAMPER};
use crate::Result;
use hao::dotnet::WriterHook;
use hao::prelude::well_known::{
    AssemblyMethod, BitConverterMethod, BufferMethod, EnvironmentMethod, FileMethod, StringMethod,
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

/// Appends the FNV-1a-64 of the image as a self-describing frame trailer.
#[derive(Debug, Default)]
struct TrailerHook;

impl WriterHook for TrailerHook {
    fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> hao::error::Result<()> {
        let hash = fnv1a64(bytes);
        trailer::append_frame(bytes, &hash.to_le_bytes(), MAGIC_ANTITAMPER);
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

/// Injects `HaoAntiTamper.Verify()`: read the assembly file, locate this
/// protection's frame, FNV-1a-64 the body before it, and `Environment.Exit(0)`
/// if it mismatches the frame's stored hash.
fn inject_verify(module: &mut Module) -> Result<Entry<Method>> {
    let bytes = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));
    let byte_tok: MemberToken = module.corlib_type(SystemType::Byte)?.into();
    let asm_ty = module.import_well_known_type(SystemReflectionType::Assembly)?;
    let exception = module.corlib_type(SystemType::Exception)?;

    let get_exec = module.import_well_known_method(AssemblyMethod::GetExecutingAssembly)?;
    let get_location = module.import_well_known_method(AssemblyMethod::GetLocation)?;
    let is_null = module.import_well_known_method(StringMethod::IsNullOrEmpty)?;
    let read_all = module.import_well_known_method(FileMethod::ReadAllBytes)?;
    let to_u64 = module.import_well_known_method(BitConverterMethod::ToUInt64)?;
    let block_copy = module.import_well_known_method(BufferMethod::BlockCopy)?;
    let exit = module.import_well_known_method(EnvironmentMethod::Exit)?;

    // `Fnv(data)` hashes all of `data`; the frame helpers slice out the body and
    // locate the stored hash. Hand-emitted (loop / offset arithmetic) so
    // `Verify` reads as straight-line calls.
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
        e.ldloc(i).ldarg(0).op(OpCode::Ldlen).op(OpCode::Conv_I4);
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
    let frame_start_body = trailer::frame_start_body(MAGIC_ANTITAMPER);
    let slice_body = trailer::slice_body(block_copy, byte_tok);

    let class = hao::dotnet_class! { &mut *module =>
        static class "".HaoAntiTamper {
            fn Fnv(data: { bytes.clone() }) -> i64 = fnv_body;
            fn FrameStart(data: { bytes.clone() }) -> i32 = frame_start_body;
            fn Slice(data: { bytes.clone() }, off: i32, len: i32) -> { bytes.clone() } = slice_body;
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
                    frame_start: static FrameStart,
                    slice: static Slice,
                    fnv: static Fnv,
                    to_u64: static to_u64,
                    exit: static exit,
                },
                body {
                    let asm: Assembly = get_exec();
                    let loc: string = asm.get_loc();
                    if is_null(loc) { return; }
                    let data: bytes = read_all(loc);
                    let start: i32 = frame_start(data);
                    let body: bytes = slice(data, 0, start);
                    let h: i64 = fnv(body);
                    let stored: i64 = to_u64(data, start);
                    if h == stored { return; }
                    exit(0);
                },
                catch |e| {
                    // A short/unreadable file or missing frame throws: fail
                    // closed, don't swallow.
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
