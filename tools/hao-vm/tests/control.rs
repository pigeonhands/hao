//! `jmp`, `ckfinite`, `break` and the `no.` prefix.

use hao::dotnet::il::{Emitter, Instruction, MemberToken, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("Control", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// `static <ret> name(<params>) { <body> }`.
fn method(
    module: &mut Module,
    name: &str,
    ret: TypeSig,
    params: Vec<TypeSig>,
    body: impl FnOnce(&mut Emitter) + 'static,
) -> Entry<Method> {
    let holder = module.add_static_class("Control", name).unwrap();
    holder.add_method(
        Method::public_static(name, MethodSig::new_static(ret, params))
            .with_body(Emitter::build(body)),
    )
}

#[test]
fn jmp_passes_the_current_arguments_and_returns_the_targets_result() {
    // static int Target(int a, int b) => a - b;
    // static int Entry(int a, int b) { a = a * 2; jmp Target; }
    let mut module = module();
    let two_ints = vec![TypeSig::INT32, TypeSig::INT32];
    let target = method(
        &mut module,
        "Target",
        TypeSig::INT32,
        two_ints.clone(),
        |e| {
            e.ldarg(0).ldarg(1).op(OpCode::Sub).ret();
        },
    );
    let entry = method(&mut module, "Entry", TypeSig::INT32, two_ints, move |e| {
        e.ldarg(0).ldc_i4(2).op(OpCode::Mul).starg(0);
        e.emit(Instruction::new(
            OpCode::Jmp,
            Operand::Token(MemberToken::Method(target)),
        ));
    });
    assert_eq!(
        run_method(&entry, &[Value::I32(10), Value::I32(3)]),
        Some(Value::I32(17))
    );
}

#[test]
fn ckfinite_throws_on_nan_and_infinity() {
    // try { ckfinite(x); return 1; } catch (ArithmeticException) { return -1; }
    let mut module = module();
    let arithmetic = module.corlib_type(SystemType::ArithmeticException).unwrap();
    let check = method(
        &mut module,
        "Check",
        TypeSig::INT32,
        vec![TypeSig::FLOAT64],
        move |e| {
            let result = e.declare_local(TypeSig::INT32);
            e.try_catch(
                arithmetic,
                |e| {
                    e.ldarg(0).op(OpCode::Ckfinite).op(OpCode::Pop);
                    e.ldc_i4(1).stloc(result);
                },
                |e| {
                    e.pop().ldc_i4(-1).stloc(result);
                },
            );
            e.ldloc(result).ret();
        },
    );
    let run = |x: f64| run_method(&check, &[Value::F64(x, hao_vm::value::FloatWidth::R8)]);
    assert_eq!(run(2.5), Some(Value::I32(1)));
    assert_eq!(run(f64::NAN), Some(Value::I32(-1)));
    assert_eq!(run(f64::INFINITY), Some(Value::I32(-1)));
}

#[test]
fn break_and_the_no_prefix_change_nothing() {
    let mut module = module();
    let m = method(&mut module, "Quiet", TypeSig::INT32, vec![], |e| {
        e.op(OpCode::Break);
        e.emit(Instruction::new(OpCode::No, Operand::Int32(1)));
        e.ldc_i4(5).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(5)));
}
