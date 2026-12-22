//! A callee's body is held to the same standard as the entry method's, `ref`
//! arguments write back to the caller, and `newarr` zero-fills by element type.

use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode, Operand};
use hao::prelude::*;
use hao_vm::interp::StaticStore;
use hao_vm::value::Value;

fn module() -> Module {
    Module::new("S", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

#[test]
fn callee_with_unsupported_opcode_bails() {
    // static int Thrower(int x) { if (x > 0) throw null; return x; }
    // A caller reaching `throw` inside the callee must not run on past it.
    let mut module = module();
    let holder = module.add_static_class("S", "Holder").unwrap();
    let thrower = holder.add_method(
        Method::public_static(
            "Thrower",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldnull),
                Instruction::simple(OpCode::Throw),
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );
    let caller = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(7),
            Instruction::call(thrower),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    assert_eq!(
        hao_vm::Run::body(&caller)
            .statics(&mut StaticStore::new())
            .value(),
        None
    );
}

#[test]
fn ref_argument_writes_back_to_the_callers_local() {
    // static void Bump(ref int x) { x = x + 5; }
    // int n = 10; Bump(ref n); Bump(ref n); return n;   // => 20
    let mut module = module();
    let holder = module.add_static_class("S", "Refs").unwrap();
    let bump = holder.add_method(
        Method::public_static(
            "Bump",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![TypeSig::ByRef(Box::new(TypeSig::INT32))],
            ),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(0);
            e.op(OpCode::Ldind_I4);
            e.ldc_i4(5);
            e.op(OpCode::Add);
            e.op(OpCode::Stind_I4);
            e.ret();
        })),
    );
    let caller = hao::managed_body! {
        methods { Bump: static bump },
        result: i32,
        body {
            let n: i32 = 10;
            Bump(ref n);
            Bump(ref n);
            return n;
        },
    };
    assert_eq!(
        hao_vm::Run::body(&caller)
            .statics(&mut StaticStore::new())
            .value(),
        Some(Value::I32(20))
    );
}

#[test]
fn ldind_and_stind_through_a_local_pointer() {
    // int n = 3; ref int p = ref n; p = p * 7; return n;   // => 21
    let caller = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(3),
            Instruction::new(OpCode::Stloc_0, Operand::None),
            Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
            Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
            Instruction::simple(OpCode::Ldind_I4),
            Instruction::ldc_i4(7),
            Instruction::simple(OpCode::Mul),
            Instruction::simple(OpCode::Stind_I4),
            Instruction::new(OpCode::Ldloc_0, Operand::None),
            Instruction::simple(OpCode::Ret),
        ],
        locals: vec![TypeSig::INT32],
        ..Default::default()
    };
    assert_eq!(
        hao_vm::Run::body(&caller)
            .statics(&mut StaticStore::new())
            .value(),
        Some(Value::I32(21))
    );
}

#[test]
fn newarr_zero_fills_by_element_type() {
    let mut module = module();
    let run = |body: MethodBody| {
        hao_vm::Run::body(&body)
            .statics(&mut StaticStore::new())
            .value()
    };
    let long = hao::managed_body! {
        module: &mut module,
        result: i64,
        body { let a: [i64] = array(3); let x: i64 = a[0]; return x; },
    }
    .unwrap();
    let double = hao::managed_body! {
        module: &mut module,
        result: f64,
        body { let a: [f64] = array(3); let x: f64 = a[0]; return x; },
    }
    .unwrap();
    let string = hao::managed_body! {
        module: &mut module,
        result: string,
        body { let a: [string] = array(3); let x: string = a[0]; return x; },
    }
    .unwrap();
    assert_eq!(run(long), Some(Value::I64(0)));
    assert!(matches!(run(double), Some(Value::F64(z, _)) if z == 0.0));
    assert_eq!(run(string), Some(Value::Null));
}
