//! `Purity::Strict`: a run that stops on an unmodeled call, an effect, an
//! environment read or a P/Invoke call, where the permissive default skips
//! or answers them.

use hao::dotnet::il::{Emitter, Instruction, OpCode};
use hao::prelude::well_known::{ConsoleMethod, EnvironmentMethod, StringMethod};
use hao::prelude::*;
use hao_vm::{
    eval, eval_pure, Impurity, Purity, Run, StaticStore, UnmodeledCall, Value, VmError, VmOptions,
};

fn module() -> Module {
    Module::new("Pure", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn strict(method: &Entry<Method>) -> Result<Value, VmError> {
    let opts = VmOptions {
        purity: Purity::Strict,
        ..VmOptions::default()
    };
    Run::method(method)
        .statics(&mut StaticStore::new())
        .options(opts)
        .explained()
}

fn add(holder: &Entry<TypeDef>, name: &str, body: impl FnOnce(&mut Emitter)) -> Entry<Method> {
    holder.add_method(
        Method::public_static(name, MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_body(Emitter::build(body)),
    )
}

#[test]
fn console_output_is_an_effect() {
    let mut module = module();
    let write = module
        .import_well_known_method(ConsoleMethod::WriteLineStr)
        .unwrap();
    // Console.WriteLine("hi"); return 5;
    let body = Emitter::build(|e| {
        e.ldstr("hi").emit(Instruction::call(write.clone()));
        e.ldc_i4(5).ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::I32(5)));
    assert_eq!(eval_pure(&body, &[]), None);
    let holder = module.add_static_class("Pure", "Holder").unwrap();
    let method = add(&holder, "Entry", |e| {
        e.ldstr("hi").emit(Instruction::call(write));
        e.ldc_i4(5).ret();
    });
    assert!(matches!(
        strict(&method),
        Err(VmError::Impure(Impurity::EffectOrEnvironment(_)))
    ));
}

#[test]
fn an_unmodeled_call_is_refused_even_when_its_result_is_dropped() {
    let mut module = module();
    let widget = module.corlib_type(("System.Unmodeled", "Widget")).unwrap();
    let poke = module
        .import_method_on(
            &widget,
            "Poke",
            MethodSig::new_static(TypeSig::INT32, vec![]),
        )
        .unwrap();
    let holder = module.add_static_class("Pure", "Holder").unwrap();
    // _ = Widget.Poke(); return 3;
    let method = add(&holder, "Entry", |e| {
        e.emit(Instruction::call(poke)).op(OpCode::Pop);
        e.ldc_i4(3).ret();
    });
    let permissive = Run::method(&method)
        .statics(&mut StaticStore::new())
        .options(VmOptions::default())
        .explained();
    assert_eq!(permissive.ok(), Some(Value::I32(3)));
    match strict(&method) {
        Err(VmError::Impure(Impurity::Unmodeled(UnmodeledCall::Other(name)))) => {
            assert!(name.contains("Widget"), "{name}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_environment_read_in_a_callee_is_refused() {
    let mut module = module();
    let cpus = module
        .import_well_known_method(EnvironmentMethod::GetProcessorCount)
        .unwrap();
    let holder = module.add_static_class("Pure", "Holder").unwrap();
    let inner = add(&holder, "Cpus", |e| {
        e.emit(Instruction::call(cpus)).ret();
    });
    let outer = add(&holder, "Entry", |e| {
        e.emit(Instruction::call(MemberToken::Method(inner)));
        e.ldc_i4(1).op(OpCode::Add).ret();
    });
    assert!(matches!(
        strict(&outer),
        Err(VmError::Impure(Impurity::EffectOrEnvironment(_)))
    ));
}

#[test]
fn modeled_value_computations_still_fold() {
    let mut module = module();
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    let length = module
        .import_well_known_method(StringMethod::GetLength)
        .unwrap();
    // return string.Concat("ab", "cde").Length;
    let body = Emitter::build(|e| {
        e.ldstr("ab").ldstr("cde").emit(Instruction::call(concat));
        e.emit(Instruction::callvirt(length)).ret();
    });
    assert_eq!(eval_pure(&body, &[]), Some(Value::I32(5)));
}
