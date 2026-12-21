//! The anti-tamper protection (cross-platform tamper detection).
//!
//! A FNV-1a-64 hash of the written image is appended as a self-describing frame
//! trailer (see `trailer`) past the last section, which the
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
//! Limitation: the check fails open when `Assembly.Location` is empty (an
//! assembly loaded from bytes, a single-file bundle, or ReadyToRun/AOT) — there
//! is no on-disk image to re-hash and no portable managed way to read the
//! loaded module's own bytes, so such a deployment runs unverified. See the
//! inline note at the `Location` check.
//!
//! This detects modification; it is not cryptographic (FNV is unkeyed, so a
//! determined attacker can recompute it). RSA-signed integrity is a follow-up.

use crate::pipeline::{Context, Protection};
use crate::protections::tamper::{self, TamperAction};
use crate::protections::trailer::{self, MAGIC_ANTITAMPER};
use crate::Result;
use hao::dotnet::WriterHook;
use hao::prelude::well_known::{
    AssemblyMethod, BitConverterMethod, BufferMethod, FileMethod, StringMethod,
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
#[non_exhaustive]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct AntiTamper {
    action: TamperAction,
}

impl AntiTamper {
    /// An anti-tamper protection with default settings (exits with code 0 on a
    /// detected tamper).
    pub fn new() -> Self {
        Self::default()
    }

    /// Set what the injected check does when it detects tampering. The default
    /// is [`TamperAction::Exit(0)`](TamperAction::Exit).
    pub fn on_tamper(mut self, action: TamperAction) -> Self {
        self.action = action;
        self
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

    fn image_bytes_phase(&self) -> hao::dotnet::ImageBytesPhase {
        // The hash covers every preceding byte, so the frame must be appended
        // after any in-place image edit (e.g. ShrinkDataDirectories).
        hao::dotnet::ImageBytesPhase::Trailer
    }
}

impl Protection for AntiTamper {
    fn name(&self) -> &str {
        "anti-tamper"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let verify = inject_verify(cx.module, &self.action)?;
        crate::protections::inject_module_cctor_call(cx.module, verify);
        Ok(())
    }

    fn on_write(&self, options: &mut hao::dotnet::WriterOptions) {
        options.add_hook(Box::new(TrailerHook));
    }
}

/// Injects `HaoAntiTamper.Verify()`: read the assembly file, locate this
/// protection's frame, FNV-1a-64 the body before it, and run `action` if it
/// mismatches the frame's stored hash.
fn inject_verify(module: &mut Module, action: &TamperAction) -> Result<Entry<Method>> {
    let bytes = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));
    let asm_ty = module.import_well_known_type(SystemReflectionType::Assembly)?;
    let exception = module.corlib_type(SystemType::Exception)?;

    let get_exec = module.import_well_known_method(AssemblyMethod::GetExecutingAssembly)?;
    let get_location = module.import_well_known_method(AssemblyMethod::GetLocation)?;
    let is_null = module.import_well_known_method(StringMethod::IsNullOrEmpty)?;
    let read_all = module.import_well_known_method(FileMethod::ReadAllBytes)?;
    let to_u64 = module.import_well_known_method(BitConverterMethod::ToUInt64)?;
    let block_copy = module.import_well_known_method(BufferMethod::BlockCopy)?;
    // The configured tamper response, emitted at both failure sites below.
    let on_tamper = tamper::action_emitter(module, action)?;

    // `Fnv(data)` hashes all of `data`; the frame helpers slice out the body and
    // locate the stored hash. The FNV-1a-64 loop reads as a `while` over the
    // byte array; the two 64-bit constants and the widening byte load
    // (`ldelem.u1; conv.u8`) have no `managed_body!` form, so they stay in tight
    // `raw` blocks.
    let fnv_body = hao::managed_body! {
        params(data: [u8]),
        result: i64,
        body {
            let h: i64 = raw |e| { e.ldc_i8(FNV_OFFSET as i64); };
            let prime: i64 = raw |e| { e.ldc_i8(FNV_PRIME as i64); };
            let n: i32 = len(data);
            let i: i32 = 0;
            while i < n {
                // (u64)data[i] — ldelem.u1 then conv.u8 (not expressible as a
                // typed `let`, which would store an i32 into an i64 local).
                let b: i64 = raw |e| {
                    data.load(e);
                    i.load(e);
                    e.op(OpCode::Ldelem_U1);
                    e.op(OpCode::Conv_U8);
                };
                h = h ^ b;
                h = h * prime;
                i += 1;
            }
            return h;
        },
    };
    let frame_start_body = trailer::frame_start_body(MAGIC_ANTITAMPER);
    let slice_body = trailer::slice_body(&mut *module, block_copy)?;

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
                },
                body {
                    let asm: Assembly = get_exec();
                    let loc: string = asm.get_loc();
                    // Known limitation (fail-open): `Assembly.Location` is the
                    // empty string for an assembly with no backing file on disk
                    // — one loaded from a byte array, embedded in a single-file
                    // bundle, or published ReadyToRun/AOT. There is no on-disk
                    // image to re-hash, and pure managed IL has no portable way
                    // to read the loaded module's own mapped bytes, so the check
                    // allows execution rather than breaking every such deploy.
                    // An attacker who can arrange an empty Location (e.g. by
                    // repackaging as single-file) therefore bypasses the hash.
                    if is_null(loc) { return; }
                    let data: bytes = read_all(loc);
                    let start: i32 = frame_start(data);
                    let body: bytes = slice(data, 0, start);
                    let h: i64 = fnv(body);
                    let stored: i64 = to_u64(data, start);
                    if h == stored { return; }
                    raw |e| { on_tamper(e); }
                },
                catch |e| {
                    // A short/unreadable file or missing frame throws: fail
                    // closed, don't swallow.
                    e.pop();
                    on_tamper(e);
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
