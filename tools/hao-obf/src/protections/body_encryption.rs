//! Method-body encryption (v1): encrypt eligible method IL at rest, rebuild it
//! at module load.
//!
//! Scoped to .NET Core / CoreCLR. Each eligible method's CIL instruction stream
//! is XOR-encrypted with the shared LCG keystream
//! ([`interp_emit::encrypt_blob`]) and stored as a byte array that the injected
//! `<Module>` initializer decrypts at load. Rather than patch the JIT's view of
//! the body in memory (which depends on CoreCLR internals and is fragile), the
//! loader rebuilds each body as a [`DynamicMethod`] from the decrypted IL — a
//! supported CoreCLR reflection API (`DynamicILInfo.SetCode`) that JIT-compiles
//! the freshly-decrypted IL on first call. The original method keeps its name
//! and signature but its body becomes a small stub that invokes the rebuilt
//! `DynamicMethod` by reflection. So the shipped image carries only the stub and
//! the ciphertext; the real IL never appears in plaintext at rest.
//!
//! ## Eligibility (the verified slice)
//!
//! In-memory rebuilding of *arbitrary* bodies needs per-build token fixups
//! (`DynamicILInfo.GetTokenFor`) and local/exception signatures for every type,
//! which is where the fragility lives. v1 restricts itself to the shape that
//! rebuilds and runs *reliably* with no token work at all:
//!
//! - `static` methods whose signature is `int(int…)` (so the stub boxes `int`
//!   args / unboxes an `int` result, and the parameter/return `Type`s are all
//!   `int`),
//! - a body with **no inline metadata tokens** — no `call`/`newobj`/`ldsfld`/
//!   `ldstr`/`ldtoken`/… — i.e. pure integer arithmetic, locals, branches and
//!   `switch`; token-free IL is self-contained and portable into a
//!   `DynamicMethod`,
//! - only `int` locals (a trivially reconstructable local signature), and
//! - no exception handlers.
//!
//! Anything else is left untouched. Methods that *call* into the BCL are thus
//! out of scope for v1; a broader slice (token remapping via `GetTokenFor`) is
//! future work.
//!
//! Opt-in (feature `body_encryption`), registered like [`vm`](super::vm) /
//! [`integrity`](super::integrity) — never part of
//! [`Obfuscator::all`](crate::Obfuscator::all).
#![cfg(feature = "body_encryption")]

use hao::dotnet::il::{compute_max_stack, OpCode, Operand, OperandType};
use hao::prelude::well_known::{SystemReflectionType, SystemType};
use hao::prelude::*;

use crate::pipeline::{Context, Protection};
use crate::protections::vm::interp_emit::{encrypt_blob, LCG_A, LCG_C};
use crate::Result;

/// `System.Reflection.Emit.Lightweight` — the facade assembly that exports
/// `DynamicMethod`/`DynamicILInfo` on .NET Core (both type-forward to
/// `System.Private.CoreLib` at runtime).
const EMIT_ASSEMBLY: &str = "System.Reflection.Emit.Lightweight";
/// Microsoft's public-key token, which the .NET Core framework facades are
/// signed with.
const MICROSOFT_TOKEN: [u8; 8] = [0xb0, 0x3f, 0x5f, 0x7f, 0x11, 0xd5, 0x0a, 0x3a];

/// Method-body encryption (see [module docs](self)). Opt-in: register with
/// [`add_protection`](crate::Obfuscator::add_protection) /
/// [`add_protection_for`](crate::Obfuscator::add_protection_for).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct BodyEncryption {}

impl BodyEncryption {
    /// A body-encryption protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

/// Whether `ty` is `System.Int32`.
fn is_i32(ty: &TypeSig) -> bool {
    matches!(ty, TypeSig::Primitive(PrimitiveType::I4))
}

/// If `sig` is the supported shape (`static int(int…)`), its parameter count.
fn eligible_params(sig: &MethodSig) -> Option<usize> {
    if sig.has_this() || !is_i32(&sig.ret) || !sig.params.iter().all(is_i32) {
        return None;
    }
    Some(sig.params.len())
}

/// The standalone LOCAL_SIG blob for `locals`, or `None` if any local is not an
/// `int` (the only type v1 can reconstruct without a metadata token). An empty
/// `Vec` means "no locals" (no `SetLocalSignature` call needed).
fn local_sig_blob(locals: &[TypeSig]) -> Option<Vec<u8>> {
    if locals.is_empty() {
        return Some(Vec::new());
    }
    if locals.len() > 127 || !locals.iter().all(is_i32) {
        return None;
    }
    let mut sig = Vec::with_capacity(locals.len() + 2);
    sig.push(0x07); // LOCAL_SIG calling convention
    sig.push(locals.len() as u8); // compressed count (< 128)
    sig.extend(std::iter::repeat_n(0x08u8, locals.len())); // ELEMENT_TYPE_I4 each
    Some(sig)
}

/// The variable/argument index of a `ShortVar`/`Var` operand.
fn var_index(op: &Operand) -> Option<u16> {
    match op {
        Operand::Local(i) | Operand::Arg(i) => Some(*i),
        _ => None,
    }
}

/// Serializes a token-free method body into its raw CIL instruction stream
/// (no header), resolving branch targets to byte offsets — exactly what
/// `DynamicILInfo.SetCode` consumes.
///
/// Returns `None` if the body uses any inline metadata token (making it not
/// self-contained) or a short branch whose target is out of `i8` range.
fn il_stream(body: &MethodBody) -> Option<Vec<u8>> {
    let instrs = &body.instructions;
    // Byte offset of each instruction; `offsets[i+1]` is the offset just after
    // instruction `i`.
    let mut offsets = Vec::with_capacity(instrs.len() + 1);
    let mut cursor = 0u32;
    offsets.push(0u32);
    for ins in instrs {
        cursor += ins.size() as u32;
        offsets.push(cursor);
    }

    let mut code = Vec::with_capacity(cursor as usize);
    for (index, ins) in instrs.iter().enumerate() {
        if ins.opcode.is_two_byte() {
            code.push(0xFE);
        }
        code.push(ins.opcode.value() as u8);
        let next = offsets[index + 1] as i64;
        match (ins.opcode.operand_type(), &ins.operand) {
            (OperandType::None, Operand::None) => {}
            (OperandType::ShortI, Operand::Int32(v)) => code.push(*v as u8),
            (OperandType::I, Operand::Int32(v)) => code.extend_from_slice(&v.to_le_bytes()),
            (OperandType::I8, Operand::Int64(v)) => code.extend_from_slice(&v.to_le_bytes()),
            (OperandType::ShortR, Operand::Float32(v)) => code.extend_from_slice(&v.to_le_bytes()),
            (OperandType::R, Operand::Float64(v)) => code.extend_from_slice(&v.to_le_bytes()),
            (OperandType::ShortBranch, Operand::Target(t)) => {
                let rel = offsets[t.0] as i64 - next;
                code.push(i8::try_from(rel).ok()? as u8);
            }
            (OperandType::Branch, Operand::Target(t)) => {
                let rel = (offsets[t.0] as i64 - next) as i32;
                code.extend_from_slice(&rel.to_le_bytes());
            }
            (OperandType::Switch, Operand::Switch(targets)) => {
                code.extend_from_slice(&(targets.len() as u32).to_le_bytes());
                for t in targets {
                    let rel = (offsets[t.0] as i64 - next) as i32;
                    code.extend_from_slice(&rel.to_le_bytes());
                }
            }
            (OperandType::ShortVar, op) => code.push(var_index(op)? as u8),
            (OperandType::Var, op) => code.extend_from_slice(&var_index(op)?.to_le_bytes()),
            // Method/Field/Type/Tok/String/Sig — an inline token, not self-contained.
            _ => return None,
        }
    }
    Some(code)
}

/// An eligible method captured for encryption.
struct Target {
    method: Entry<Method>,
    /// The plaintext CIL instruction stream.
    il: Vec<u8>,
    /// Max evaluation-stack depth (for `SetCode`).
    max_stack: u16,
    /// Parameter count (all `int`).
    nparams: usize,
    /// LOCAL_SIG blob, or `None` when the method has no locals.
    local_sig: Option<Vec<u8>>,
}

/// One method's data the `Build` loader bakes in: the ciphertext IL plus what
/// `DynamicMethod`/`SetCode` need. (Owned, so it can move into the IL closure.)
struct EncryptedBody {
    cipher: Vec<u8>,
    max_stack: u16,
    nparams: usize,
    local_sig: Option<Vec<u8>>,
}

impl Protection for BodyEncryption {
    fn name(&self) -> &str {
        "body-encryption"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        // The loader rebuilds bodies through DynamicMethod/DynamicILInfo from the
        // .NET Core `System.Reflection.Emit.Lightweight` facade, which does not
        // exist on .NET Framework / Mono — a Framework target would fail to load
        // the injected code. Leave such modules untouched.
        if cx.module.target_runtime() == Some(TargetRuntime::NetFramework) {
            return Ok(());
        }

        // Snapshot targets before injecting HaoBodies so its own methods are
        // never themselves encrypted.
        let methods: Vec<Entry<Method>> = cx.target_methods().collect();

        let mut targets: Vec<Target> = Vec::new();
        for m in &methods {
            let md = m.get();
            let Some(body) = md.body.as_ref() else {
                continue;
            };
            let Some(nparams) = eligible_params(&md.signature) else {
                continue;
            };
            if !body.exception_handlers.is_empty() {
                continue;
            }
            let Some(local_sig) = local_sig_blob(&body.locals) else {
                continue;
            };
            let Some(il) = il_stream(body) else {
                continue;
            };
            let Ok(max_stack) =
                compute_max_stack(&body.instructions, &body.exception_handlers, true)
            else {
                continue;
            };
            drop(md);
            targets.push(Target {
                method: m.clone(),
                il,
                max_stack,
                nparams,
                local_sig: (!local_sig.is_empty()).then_some(local_sig),
            });
        }
        if targets.is_empty() {
            return Ok(());
        }

        let key = cx.rng.stream(self.name()).next_u32() as i32;
        let (holder_ty, method_info_ty, invoke, build) = emit_holder(cx.module, &targets, key)?;
        for (id, target) in targets.iter().enumerate() {
            install_stub(
                cx.module,
                &target.method,
                &holder_ty,
                &method_info_ty,
                &invoke,
                id as i32,
            )?;
        }
        super::inject_module_cctor_call(cx.module, build);
        cx.report_count(targets.len(), "method bodies encrypted");
        Ok(())
    }
}

/// Emits the `HaoBodies` holder: a `MethodInfo[] Bodies` field and a static
/// `Build()` that rebuilds every encrypted body into a `DynamicMethod`. Returns
/// `(HaoBodies type, MethodInfo type, MethodBase.Invoke token, Build method)` —
/// the two types let the stub read `HaoBodies.Bodies` and type its element.
fn emit_holder(
    module: &mut Module,
    targets: &[Target],
    key: i32,
) -> Result<(TypeDefOrRef, TypeDefOrRef, MemberToken, Entry<Method>)> {
    let int = module.corlib_type(SystemType::Int32)?;
    let byte = module.corlib_type(SystemType::Byte)?;
    let bytes = TypeSig::sz_array(TypeSig::U1);

    // System.Type + Type.GetTypeFromHandle(RuntimeTypeHandle).
    let type_ty = module.corlib_type(("System", "Type"))?;
    let type_sig = TypeSig::class(type_ty.clone());
    let rth = TypeSig::value_type(module.corlib_type(("System", "RuntimeTypeHandle"))?);
    let get_type = module.import_method_on(
        &type_ty,
        "GetTypeFromHandle",
        MethodSig::new_static(type_sig.clone(), vec![rth]),
    )?;

    // MethodInfo[] (the rebuilt bodies) and MethodBase.Invoke (the stub's call).
    let method_info_ty = module.import_well_known_type(SystemReflectionType::MethodInfo)?;
    // Kept for the return (the stub types `Bodies`' element with it); the live
    // `method_info_ty` is moved into the `Build` closure below.
    let method_info_ty_ret = method_info_ty.clone();
    let method_info_sig = TypeSig::class(method_info_ty.clone());
    let method_base_ty = module.import_well_known_type(SystemReflectionType::MethodBase)?;
    let obj_array = TypeSig::sz_array(TypeSig::OBJECT);
    let invoke = module.import_method_on(
        &method_base_ty,
        "Invoke",
        MethodSig::new_instance(TypeSig::OBJECT, vec![TypeSig::OBJECT, obj_array]),
    )?;

    // DynamicMethod / DynamicILInfo from the Lightweight facade.
    let corlib_major = module.corlib().map(|c| c.get().version.major).unwrap_or(9);
    module.add_assembly_ref((
        EMIT_ASSEMBLY,
        Version {
            major: corlib_major,
            ..Default::default()
        },
        &MICROSOFT_TOKEN[..],
    ));
    let dynamic_method_ty =
        module.import_type_from(EMIT_ASSEMBLY, ("System.Reflection.Emit", "DynamicMethod"))?;
    let dynamic_il_ty =
        module.import_type_from(EMIT_ASSEMBLY, ("System.Reflection.Emit", "DynamicILInfo"))?;
    let dynamic_il_sig = TypeSig::class(dynamic_il_ty.clone());
    let dm_ctor = module.import_method_on(
        &dynamic_method_ty,
        ".ctor",
        MethodSig::new_instance(
            TypeSig::VOID,
            vec![
                TypeSig::STRING,
                type_sig.clone(),
                TypeSig::sz_array(type_sig.clone()),
                type_sig.clone(),
                TypeSig::Primitive(PrimitiveType::Boolean),
            ],
        ),
    )?;
    let get_il_info = module.import_method_on(
        &dynamic_method_ty,
        "GetDynamicILInfo",
        MethodSig::new_instance(dynamic_il_sig, vec![]),
    )?;
    let set_local_sig = module.import_method_on(
        &dynamic_il_ty,
        "SetLocalSignature",
        MethodSig::new_instance(TypeSig::VOID, vec![bytes.clone()]),
    )?;
    let set_code = module.import_method_on(
        &dynamic_il_ty,
        "SetCode",
        MethodSig::new_instance(TypeSig::VOID, vec![bytes.clone(), TypeSig::INT32]),
    )?;

    let holder = module.add_static_class("", "HaoBodies")?;
    let bodies = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Bodies",
        FieldSig {
            ty: TypeSig::sz_array(method_info_sig.clone()),
        },
    ));
    let holder_token = MemberToken::TypeDef(holder.clone());

    // Owned, encrypted data for the Build closure.
    let encrypted: Vec<EncryptedBody> = targets
        .iter()
        .map(|t| EncryptedBody {
            cipher: encrypt_blob(&t.il, key),
            max_stack: t.max_stack,
            nparams: t.nparams,
            local_sig: t.local_sig.clone(),
        })
        .collect();
    let bodies_for_build = bodies.clone();
    let build_body = Emitter::build(move |e| {
        let int_type = e.declare_local(type_sig.clone());
        let owner_type = e.declare_local(type_sig.clone());
        let ptypes = e.declare_local(TypeSig::sz_array(type_sig.clone()));
        let dm = e.declare_local(TypeSig::class(dynamic_method_ty.clone()));
        let info = e.declare_local(TypeSig::class(dynamic_il_ty.clone()));
        let sig = e.declare_local(bytes.clone());
        let code = e.declare_local(bytes.clone());
        let state = e.declare_local(TypeSig::INT32);
        let di = e.declare_local(TypeSig::INT32);

        // int_type = typeof(int); owner_type = typeof(HaoBodies);
        e.ldtoken(int.clone())
            .call(get_type.clone())
            .stloc(int_type);
        e.ldtoken(holder_token.clone())
            .call(get_type.clone())
            .stloc(owner_type);
        // Bodies = new MethodInfo[n];
        e.ldc_i4(encrypted.len() as i32)
            .newarr(method_info_ty.clone())
            .stsfld(bodies_for_build.clone());

        for (id, body) in encrypted.iter().enumerate() {
            // ptypes = new Type[nparams]; ptypes[j] = int_type;
            e.ldc_i4(body.nparams as i32)
                .newarr(type_ty.clone())
                .stloc(ptypes);
            for j in 0..body.nparams {
                e.ldloc(ptypes)
                    .ldc_i4(j as i32)
                    .ldloc(int_type)
                    .op(OpCode::Stelem_Ref);
            }
            // dm = new DynamicMethod("d", int_type, ptypes, owner_type, true);
            e.ldstr("d")
                .ldloc(int_type)
                .ldloc(ptypes)
                .ldloc(owner_type)
                .ldc_i4(1)
                .newobj(dm_ctor.clone())
                .stloc(dm);
            // info = dm.GetDynamicILInfo();
            e.ldloc(dm).callvirt(get_il_info.clone()).stloc(info);
            // if locals: sig = new byte[k]; sig[..] = ...; info.SetLocalSignature(sig);
            if let Some(sig_bytes) = &body.local_sig {
                e.ldc_i4(sig_bytes.len() as i32)
                    .newarr(byte.clone())
                    .stloc(sig);
                for (k, &b) in sig_bytes.iter().enumerate() {
                    e.ldloc(sig)
                        .ldc_i4(k as i32)
                        .ldc_i4(b as i32)
                        .op(OpCode::Stelem_I1);
                }
                e.ldloc(info).ldloc(sig).callvirt(set_local_sig.clone());
            }
            // code = new byte[len]; code[..] = <ciphertext>;
            let enc = &body.cipher;
            e.ldc_i4(enc.len() as i32).newarr(byte.clone()).stloc(code);
            for (k, &b) in enc.iter().enumerate() {
                e.ldloc(code)
                    .ldc_i4(k as i32)
                    .ldc_i4(b as i32)
                    .op(OpCode::Stelem_I1);
            }
            // Decrypt code in place with the shared LCG keystream seeded by `key`:
            //   state = key;
            //   for (di = 0; di < len; di++) {
            //       code[di] = (byte)(code[di] ^ (state >> 24));
            //       state = state * A + C;
            //   }
            e.ldc_i4(key).stloc(state);
            e.ldc_i4(0).stloc(di);
            let top = e.label();
            let done = e.label();
            e.mark(top);
            e.ldloc(di)
                .ldc_i4(enc.len() as i32)
                .branch(OpCode::Bge, done);
            e.ldloc(code).ldloc(di); // array, index
            e.ldloc(code).ldloc(di).op(OpCode::Ldelem_U1);
            e.ldloc(state).ldc_i4(24).op(OpCode::Shr_Un);
            e.op(OpCode::Xor).op(OpCode::Conv_U1).op(OpCode::Stelem_I1);
            e.ldloc(state)
                .ldc_i4(LCG_A)
                .op(OpCode::Mul)
                .ldc_i4(LCG_C)
                .op(OpCode::Add)
                .stloc(state);
            e.ldloc(di).ldc_i4(1).op(OpCode::Add).stloc(di);
            e.branch(OpCode::Br, top);
            e.mark(done);
            // info.SetCode(code, maxStack);
            e.ldloc(info)
                .ldloc(code)
                .ldc_i4(body.max_stack as i32)
                .callvirt(set_code.clone());
            // Bodies[id] = dm;
            e.ldsfld(bodies_for_build.clone())
                .ldc_i4(id as i32)
                .ldloc(dm)
                .op(OpCode::Stelem_Ref);
        }
        e.ret();
    });

    let build = holder.add_method(
        Method::public_static("Build", MethodSig::new_static(TypeSig::VOID, vec![]))
            .with_body(build_body),
    );
    let holder_ty = TypeDefOrRef::TypeDef(holder.clone());
    Ok((holder_ty, method_info_ty_ret, invoke, build))
}

/// Replaces `method`'s body with a stub that invokes `Bodies[id]` by reflection:
/// `return (int)Bodies[id].Invoke(null, new object[]{ (object)arg0, … });`.
fn install_stub(
    module: &mut Module,
    method: &Entry<Method>,
    holder_ty: &TypeDefOrRef,
    method_info_ty: &TypeDefOrRef,
    invoke: &MemberToken,
    id: i32,
) -> Result<()> {
    let object_tok: MemberToken = module.corlib_type(SystemType::Object)?.into();
    let int_tok: MemberToken = module.corlib_type(SystemType::Int32)?.into();
    let nparams = method.get().signature.params.len();
    let invoke = invoke.clone();

    let body = hao::managed_body! {
        module: &mut *module,
        types {
            HaoBodies: class(holder_ty.clone()),
            MethodInfo: class(method_info_ty.clone()),
        },
        methods { invoke: virtual invoke },
        params(),
        result: i32,
        body {
            let mi_arr: [MethodInfo] = HaoBodies::Bodies;   // ldsfld Bodies
            // Bodies[id] — `id` is a macro-expansion-time Rust value.
            let mi: MethodInfo = mi_arr[const id];
            // object[] of the method's (all-int) args, each boxed. The param
            // count is only known at run time, so the array is built in a `raw`
            // loop rather than `boxed_params()` (which boxes a compile-time-fixed
            // parameter list, which a variadic stub lacks).
            let args: [object] = raw |e| {
                e.ldc_i4(nparams as i32);
                e.newarr(object_tok.clone());
                for i in 0..nparams {
                    e.dup().ldc_i4(i as i32).ldarg(i as u16);
                    e.box_(int_tok.clone());
                    e.op(OpCode::Stelem_Ref);
                }
            };
            let ret: object = mi.invoke(null, args);        // MethodBase.Invoke(null, args)
            let code: i32 = ret as i32;                     // unbox.any int
            return code;
        },
    }?;
    method.get_mut().body = Some(body);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Instruction;
    use hao::prelude::well_known::SystemType;

    /// A minimal `int Add(int, int)` body (token-free, no locals).
    fn add_body() -> MethodBody {
        Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        })
    }

    #[test]
    fn local_sig_blob_is_standalone_local_sig() {
        assert_eq!(local_sig_blob(&[]), Some(Vec::new()));
        assert_eq!(
            local_sig_blob(&[TypeSig::INT32, TypeSig::INT32]),
            Some(vec![0x07, 0x02, 0x08, 0x08])
        );
        // A non-int local is unsupported in v1.
        assert_eq!(local_sig_blob(&[TypeSig::OBJECT]), None);
    }

    #[test]
    fn eligible_params_matches_int_shape() {
        assert_eq!(
            eligible_params(&MethodSig::new_static(
                TypeSig::INT32,
                vec![TypeSig::INT32, TypeSig::INT32]
            )),
            Some(2)
        );
        // void return / object param / instance → ineligible.
        assert_eq!(
            eligible_params(&MethodSig::new_static(TypeSig::VOID, vec![])),
            None
        );
        assert_eq!(
            eligible_params(&MethodSig::new_static(
                TypeSig::INT32,
                vec![TypeSig::OBJECT]
            )),
            None
        );
    }

    #[test]
    fn il_stream_serializes_token_free_body() {
        let body = add_body();
        let il = il_stream(&body).expect("token-free");
        // ldarg.0 (0x02), ldarg.1 (0x03), add (0x58), ret (0x2a).
        assert_eq!(il, vec![0x02, 0x03, 0x58, 0x2a]);
    }

    #[test]
    fn il_stream_rejects_token_operands() {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        // A body with a `box` (inline type token) is not self-contained.
        let body = Emitter::build(|e| {
            e.ldarg(0)
                .emit(Instruction::new(
                    OpCode::Box,
                    Operand::Token(object.clone().into()),
                ))
                .ret();
        });
        assert_eq!(il_stream(&body), None);
    }

    /// At rest the stored body bytes are ciphertext, never the plaintext IL.
    #[test]
    fn stored_body_is_encrypted_at_rest() {
        let body = add_body();
        let plain = il_stream(&body).unwrap();
        let key = 0x0BAD_F00Du32 as i32;
        let cipher = encrypt_blob(&plain, key);
        assert_ne!(cipher, plain, "stored bytes differ from plaintext IL");
        // The keystream is its own inverse — decrypting recovers the IL.
        assert_eq!(encrypt_blob(&cipher, key), plain);
    }
}
