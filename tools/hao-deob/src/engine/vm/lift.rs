//! Lifting decoded VM instructions back to CIL.

use std::collections::HashMap;

use super::isa::{call_flags, VmInstr};
use super::local_types::{abt_of_typesig, infer_local_types, Abt};
use super::VmTables;
use crate::prelude::*;
use hao::dotnet::il::{Const, EmitLabel, Emitter};

use hao::dotnet::signature::TypeSig;

/// Lifts a decoded method's VM bytecode back to a CIL [`MethodBody`] — the 1:1
/// inverse of the compiler's `translate`. `start` is the method's base offset in
/// the blob, so a branch's absolute blob-offset operand maps to the local
/// instruction it targets.
pub(super) fn lift(
    decoded: &[(u32, VmInstr)],
    start: u32,
    tables: &VmTables,
    arg_types: &[TypeSig],
) -> Result<MethodBody> {
    // Absolute blob offset -> instruction index within this method.
    let offset_to_index: HashMap<u32, usize> = decoded
        .iter()
        .enumerate()
        .map(|(i, (at, _))| (start + at, i))
        .collect();
    let n = decoded.len();

    // Locals: declare max-index-plus-one slots, each typed by abstract
    // interpretation of the lifted stream: `int32`/`int64`/`float32`/`float64`
    // for numbers, the reference type stored into it for references (`object`
    // when paths disagree or only `null` is stored), `int32` for a slot never
    // stored.
    let num_locals = decoded
        .iter()
        .filter_map(|(_, vm)| match vm {
            VmInstr::Ldloc(n) | VmInstr::Stloc(n) => Some(*n as usize + 1),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let args: Vec<Abt> = arg_types.iter().map(abt_of_typesig).collect();
    let local_types = infer_local_types(decoded, start, tables, &args, num_locals);

    let mut e = Emitter::new();
    for kind in local_types {
        e.declare_local(match kind {
            Abt::I64 => TypeSig::INT64,
            Abt::R4 => TypeSig::FLOAT32,
            Abt::R8 => TypeSig::FLOAT64,
            Abt::Ref(ty) => ty,
            Abt::Null | Abt::Object => TypeSig::OBJECT,
            Abt::Unset | Abt::I32 => TypeSig::INT32,
        });
    }
    let labels: Vec<EmitLabel> = (0..n).map(|_| e.label()).collect();
    // A branch to anywhere but the start of an instruction of this method has
    // no CIL equivalent.
    let target = |abs: u32| -> Result<EmitLabel> {
        offset_to_index
            .get(&abs)
            .map(|&i| labels[i])
            .ok_or_else(|| Error::Deob(format!("vm: branch to {abs}, which starts no instruction")))
    };

    for (i, (_, vm)) in decoded.iter().enumerate() {
        e.mark(labels[i]);
        lift_one(&mut e, vm, &target, tables)?;
    }
    Ok(e.finish())
}

/// The CIL instruction for a VM call of `token` with `flags` and `argc`
/// declared arguments. The interpreter invokes through reflection, which
/// dispatches virtually and checks the receiver, so an instance call is a
/// `callvirt`. The flags and count must agree with the method `token` names;
/// a receiver of a value type is boxed on the VM's stack, which no single CIL
/// call takes.
fn call_opcode(token: &MemberToken, flags: u8, argc: u8) -> Result<OpCode> {
    let mismatch = |what: &str| Error::Deob(format!("vm: call of {}: {what}", token.name()));
    let (has_this, parameter_count) = token
        .with_method_sig(|sig| (sig.has_this(), sig.params.len()))
        .ok_or_else(|| mismatch("not a method"))?;
    if parameter_count != usize::from(argc) {
        return Err(mismatch("argument count differs from its signature"));
    }
    if flags & call_flags::IS_CTOR != 0 {
        return if token.is_ctor() {
            Ok(OpCode::Newobj)
        } else {
            Err(mismatch("constructs with a method that is no constructor"))
        };
    }
    if token.is_ctor() {
        return Err(mismatch("calls a constructor without constructing"));
    }
    if has_this != (flags & call_flags::HAS_THIS != 0) {
        return Err(mismatch("receiver flag differs from its signature"));
    }
    if !has_this {
        return Ok(OpCode::Call);
    }
    // A type of another assembly that isn't loaded is taken to be a class.
    let on_value_type = token
        .declaring_type()
        .and_then(|owner| owner.resolve_definition())
        .is_some_and(|owner| owner.get().is_value_type());
    if on_value_type {
        return Err(mismatch("instance call on a value type"));
    }
    Ok(OpCode::Callvirt)
}

/// Emits the CIL for one [`VmInstr`].
pub(super) fn lift_one(
    e: &mut Emitter,
    vm: &VmInstr,
    target: &impl Fn(u32) -> Result<EmitLabel>,
    tables: &VmTables,
) -> Result<()> {
    use VmInstr as V;
    // Nullary opcodes that map straight to a CIL opcode.
    if let Some(op) = simple_opcode(vm) {
        e.op(op);
        return Ok(());
    }
    match vm {
        V::Nop => {
            e.op(OpCode::Nop);
        }
        V::Pop => {
            e.pop();
        }
        V::Dup => {
            e.dup();
        }
        V::LdNull => {
            e.ldnull();
        }
        V::LdcI4(v) => {
            e.ldc_i4(*v);
        }
        V::LdcI8(v) => {
            e.ldc_i8(*v);
        }
        V::LdcR4(v) => {
            e.load_const(&Const::R4(*v));
        }
        V::LdcR8(v) => {
            e.load_const(&Const::R8(*v));
        }
        V::Ldarg(n) => {
            e.ldarg(*n);
        }
        V::Starg(n) => {
            e.starg(*n);
        }
        V::Ldloc(n) => {
            e.ldloc(*n);
        }
        V::Stloc(n) => {
            e.stloc(*n);
        }
        V::Br(t) => {
            e.branch(OpCode::Br, target(*t)?);
        }
        V::Brtrue(t) => {
            e.branch(OpCode::Brtrue, target(*t)?);
        }
        V::Brfalse(t) => {
            e.branch(OpCode::Brfalse, target(*t)?);
        }
        V::Beq(t) => {
            e.branch(OpCode::Beq, target(*t)?);
        }
        V::BneUn(t) => {
            e.branch(OpCode::Bne_Un, target(*t)?);
        }
        V::Bge(t) => {
            e.branch(OpCode::Bge, target(*t)?);
        }
        V::BgeUn(t) => {
            e.branch(OpCode::Bge_Un, target(*t)?);
        }
        V::Bgt(t) => {
            e.branch(OpCode::Bgt, target(*t)?);
        }
        V::BgtUn(t) => {
            e.branch(OpCode::Bgt_Un, target(*t)?);
        }
        V::Ble(t) => {
            e.branch(OpCode::Ble, target(*t)?);
        }
        V::BleUn(t) => {
            e.branch(OpCode::Ble_Un, target(*t)?);
        }
        V::Blt(t) => {
            e.branch(OpCode::Blt, target(*t)?);
        }
        V::BltUn(t) => {
            e.branch(OpCode::Blt_Un, target(*t)?);
        }
        V::Switch(ts) => {
            e.switch(ts.iter().map(|&t| target(t)).collect::<Result<_>>()?);
        }
        V::Ret => {
            e.ret();
        }
        V::Call {
            method,
            argc,
            flags,
        } => {
            let tok = tables
                .methods
                .get(*method as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: method index {method} out of range")))?;
            let opcode = call_opcode(&tok, *flags, *argc)?;
            e.emit(Instruction::new(opcode, Operand::Token(tok)));
        }
        V::Ldfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.ldfld(tok);
        }
        V::Ldsfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.ldsfld(tok);
        }
        V::Stsfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.stsfld(tok);
        }
        V::Stfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.stfld(tok);
        }
        V::Ldstr(n) => {
            let s = tables
                .strings
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: string index {n} out of range")))?;
            e.ldstr(s);
        }
        // Handled by `simple_opcode` above.
        _ => unreachable!("simple opcode not handled by simple_opcode"),
    }
    Ok(())
}

/// The CIL opcode a nullary arithmetic/bitwise/comparison [`VmInstr`] maps to.
fn simple_opcode(vm: &VmInstr) -> Option<OpCode> {
    use VmInstr as V;
    Some(match vm {
        V::Add => OpCode::Add,
        V::Sub => OpCode::Sub,
        V::Mul => OpCode::Mul,
        V::Div => OpCode::Div,
        V::DivUn => OpCode::Div_Un,
        V::Rem => OpCode::Rem,
        V::RemUn => OpCode::Rem_Un,
        V::And => OpCode::And,
        V::Or => OpCode::Or,
        V::Xor => OpCode::Xor,
        V::Shl => OpCode::Shl,
        V::Shr => OpCode::Shr,
        V::ShrUn => OpCode::Shr_Un,
        V::Neg => OpCode::Neg,
        V::Not => OpCode::Not,
        V::ConvI4 => OpCode::Conv_I4,
        V::ConvI8 => OpCode::Conv_I8,
        V::ConvU4 => OpCode::Conv_U4,
        V::ConvU8 => OpCode::Conv_U8,
        V::ConvU1 => OpCode::Conv_U1,
        V::ConvU2 => OpCode::Conv_U2,
        V::ConvR4 => OpCode::Conv_R4,
        V::ConvR8 => OpCode::Conv_R8,
        V::ConvRUn => OpCode::Conv_R_Un,
        V::Ceq => OpCode::Ceq,
        V::Cgt => OpCode::Cgt,
        V::CgtUn => OpCode::Cgt_Un,
        V::Clt => OpCode::Clt,
        V::CltUn => OpCode::Clt_Un,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::keystream::Lcg;
    use crate::engine::vm::isa::OperandCipher;
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    fn tables(methods: Vec<MemberToken>) -> VmTables {
        VmTables {
            code: Vec::new(),
            lcg: Lcg {
                seed: 0,
                a: 0,
                c: 0,
            },
            opcode_map: Vec::new(),
            entries: Vec::new(),
            methods,
            fields: Vec::new(),
            strings: Vec::new(),
            cipher: OperandCipher::IDENTITY,
        }
    }

    #[test]
    fn a_branch_into_the_middle_of_nowhere_is_refused() {
        let inside = [(0, VmInstr::Br(5)), (5, VmInstr::Ret)];
        assert!(lift(&inside, 100, &tables(Vec::new()), &[]).is_err());
        let aligned = [(0, VmInstr::Br(105)), (5, VmInstr::Ret)];
        let body = lift(&aligned, 100, &tables(Vec::new()), &[]).unwrap();
        assert_eq!(body.instructions.len(), 2);
    }

    /// A class with an instance method, a static method and a constructor,
    /// and a struct with an instance method.
    fn members() -> (Module, [MemberToken; 4]) {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let value_type = module.corlib_type(SystemType::ValueType).unwrap();
        let class = module.add_type(TypeDef::new(TypeAttributes::Public, "T", "C", Some(object)));
        let structure = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Sealed,
            "T",
            "S",
            Some(value_type),
        ));
        let instance = |owner: &Entry<TypeDef>| {
            owner.add_method(Method::new(
                MethodFlags::Public,
                "Get",
                MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
            ))
        };
        let members = [
            instance(&class).into(),
            class
                .add_method(Method::public_static(
                    "Make",
                    MethodSig::new_static(TypeSig::INT32, vec![]),
                ))
                .into(),
            class.add_method(Method::new_ctor(vec![])).into(),
            instance(&structure).into(),
        ];
        (module, members)
    }

    #[test]
    fn a_call_is_lifted_only_when_its_flags_fit_the_method() {
        use call_flags::{HAS_THIS, IS_CTOR, PUSH_RESULT};
        let (_module, [instance, static_method, constructor, on_struct]) = members();

        assert_eq!(
            call_opcode(&instance, HAS_THIS | PUSH_RESULT, 1).unwrap(),
            OpCode::Callvirt
        );
        assert_eq!(
            call_opcode(&static_method, PUSH_RESULT, 0).unwrap(),
            OpCode::Call
        );
        assert_eq!(
            call_opcode(&constructor, IS_CTOR | PUSH_RESULT, 0).unwrap(),
            OpCode::Newobj
        );

        // A receiver flag or argument count the signature contradicts.
        assert!(call_opcode(&instance, PUSH_RESULT, 1).is_err());
        assert!(call_opcode(&static_method, HAS_THIS, 0).is_err());
        assert!(call_opcode(&instance, HAS_THIS, 2).is_err());
        // Constructing with a method, calling a constructor.
        assert!(call_opcode(&static_method, IS_CTOR, 0).is_err());
        assert!(call_opcode(&constructor, HAS_THIS, 0).is_err());
        // A boxed receiver can't be handed to a value type's method.
        assert!(call_opcode(&on_struct, HAS_THIS, 1).is_err());
    }
}
