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
use hao::prelude::well_known::SystemType;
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
pub struct AntiTamper {
    _private: (),
}

impl AntiTamper {
    /// An anti-tamper protection with default settings.
    pub fn new() -> Self {
        Self::default()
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
    let u64_ty = TypeSig::Primitive(PrimitiveType::U8);
    let byte_array = TypeSig::sz_array(TypeSig::Primitive(PrimitiveType::U1));

    let assembly = module.corlib_type(("System.Reflection", "Assembly"))?;
    let get_exec = module.import_method_on(
        &assembly,
        "GetExecutingAssembly",
        MethodSig::new_static(TypeSig::class(assembly.clone()), vec![]),
    )?;
    let get_location = module.import_method_on(
        &assembly,
        "get_Location",
        MethodSig::new_instance(TypeSig::STRING, vec![]),
    )?;
    let string_ty = module.corlib_type(SystemType::String)?;
    let is_null_or_empty = module.import_method_on(
        &string_ty,
        "IsNullOrEmpty",
        MethodSig::new_static(TypeSig::BOOL, vec![TypeSig::STRING]),
    )?;
    let file = module.corlib_type(("System.IO", "File"))?;
    let read_all = module.import_method_on(
        &file,
        "ReadAllBytes",
        MethodSig::new_static(byte_array.clone(), vec![TypeSig::STRING]),
    )?;
    let bit_converter = module.corlib_type(("System", "BitConverter"))?;
    let to_u64 = module.import_method_on(
        &bit_converter,
        "ToUInt64",
        MethodSig::new_static(u64_ty, vec![byte_array.clone(), TypeSig::INT32]),
    )?;
    let environment = module.corlib_type(("System", "Environment"))?;
    let exit = module.import_method_on(
        &environment,
        "Exit",
        MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
    )?;

    let class = module.add_static_class("", "HaoIntegrity")?;
    let body = Emitter::build(move |e| {
        let loc = e.declare_local(TypeSig::STRING);
        let data = e.declare_local(byte_array);
        let n = e.declare_local(TypeSig::INT32);
        let h = e.declare_local(TypeSig::INT64);
        let i = e.declare_local(TypeSig::INT32);

        let ret = e.label();
        // loc = Assembly.GetExecutingAssembly().Location
        e.emit(Instruction::call(get_exec));
        e.emit(Instruction::callvirt(get_location)).stloc(loc);
        // if (string.IsNullOrEmpty(loc)) return;
        e.ldloc(loc).emit(Instruction::call(is_null_or_empty));
        e.branch(OpCode::Brtrue, ret);
        // data = File.ReadAllBytes(loc); n = data.Length;
        e.ldloc(loc).emit(Instruction::call(read_all)).stloc(data);
        e.ldloc(data).op(OpCode::Ldlen).op(OpCode::Conv_I4).stloc(n);
        // if (n < 8) return;
        e.ldloc(n).ldc_i4(8).branch(OpCode::Blt, ret);
        // h = FNV_OFFSET; i = 0;
        e.emit(Instruction::new(
            OpCode::Ldc_I8,
            Operand::Int64(FNV_OFFSET as i64),
        ))
        .stloc(h);
        e.ldc_i4(0).stloc(i);
        // for (; i < n - 8; i++) { h ^= data[i]; h *= PRIME; }
        let top = e.label();
        let after = e.label();
        e.mark(top);
        e.ldloc(i).ldloc(n).ldc_i4(8).op(OpCode::Sub);
        e.branch(OpCode::Bge, after);
        e.ldloc(h)
            .ldloc(data)
            .ldloc(i)
            .op(OpCode::Ldelem_U1)
            .op(OpCode::Conv_U8)
            .op(OpCode::Xor)
            .stloc(h);
        e.ldloc(h)
            .emit(Instruction::new(
                OpCode::Ldc_I8,
                Operand::Int64(FNV_PRIME as i64),
            ))
            .op(OpCode::Mul)
            .stloc(h);
        e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
        e.branch(OpCode::Br, top);
        e.mark(after);
        // stored = BitConverter.ToUInt64(data, n - 8);
        e.ldloc(data).ldloc(n).ldc_i4(8).op(OpCode::Sub);
        e.emit(Instruction::call(to_u64));
        // if (stored == h) return; else Environment.Exit(0);
        e.ldloc(h).op(OpCode::Ceq).branch(OpCode::Brtrue, ret);
        e.ldc_i4(0).emit(Instruction::call(exit));
        e.mark(ret);
        e.ret();
    });

    Ok(class.add_method(
        Method::public_static("Verify", MethodSig::new_static(TypeSig::VOID, vec![]))
            .with_body(body),
    ))
}
