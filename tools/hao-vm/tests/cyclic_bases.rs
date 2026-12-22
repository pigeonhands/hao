//! A module whose types inherit from each other in a circle (`A : B`,
//! `B : A`, and interfaces `I : J`, `J : I`) can't be loaded by .NET, but a
//! forged file can hold one. Every walk up a type's bases ends on it.

use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
use hao::prelude::well_known::{ArrayMethod, StringMethod, SystemType, TypeMethod};
use hao::prelude::*;
use hao_vm::{Run, Value, VmLimits, VmOptions};

struct Forged {
    module: Module,
    a: Entry<TypeDef>,
    unrelated: Entry<TypeDef>,
    other_interface: Entry<TypeDef>,
}

fn class(module: &mut Module, name: &str, base: TypeDefOrRef) -> Entry<TypeDef> {
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Cyc",
        name,
        Some(base),
    ));
    ty.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ret();
    })));
    ty
}

fn interface(module: &mut Module, name: &str) -> Entry<TypeDef> {
    module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Interface | TypeAttributes::Abstract,
        "Cyc",
        name,
        None,
    ))
}

fn implement(ty: &Entry<TypeDef>, interface: &Entry<TypeDef>) {
    ty.get_mut().interfaces.push(InterfaceImpl {
        interface: TypeDefOrRef::TypeDef(interface.clone()),
        custom_attributes: Vec::new(),
    });
}

/// The circular module, written to a PE image and read back, so the types
/// are the ones a loader would hand out.
fn forged() -> Forged {
    let mut module = Module::new("Cyc", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let a = class(&mut module, "A", object.clone());
    let b = class(&mut module, "B", TypeDefOrRef::TypeDef(a.clone()));
    a.get_mut().extends = Some(TypeDefOrRef::TypeDef(b.clone()));
    class(&mut module, "Unrelated", object);
    let i = interface(&mut module, "I");
    let j = interface(&mut module, "J");
    interface(&mut module, "K");
    implement(&i, &j);
    implement(&j, &i);
    implement(&a, &i);

    let image = module.write().expect("the circular module is written");
    let module = Module::from_bytes(&image).expect("and read back");
    let find = |name: &str| module.find_type(("Cyc", name)).expect("the type is there");
    let (a, unrelated, other_interface) = (find("A"), find("Unrelated"), find("K"));
    assert!(
        matches!(&a.get().extends, Some(TypeDefOrRef::TypeDef(base)) if base.get().name == "B")
    );
    Forged {
        module,
        a,
        unrelated,
        other_interface,
    }
}

fn ctor(ty: &Entry<TypeDef>) -> Entry<Method> {
    let found = ty.get().methods.iter().find(|m| m.get().is_ctor()).cloned();
    found.expect("the class has a constructor")
}

/// Runs a body under a small step budget: a walk that never ends isn't
/// charged steps, so it would hang rather than stop on the budget.
fn run(body: &hao::dotnet::il::MethodBody) -> Option<Value> {
    let options = VmOptions {
        limits: VmLimits {
            steps: 1000,
            ..VmLimits::default()
        },
        ..VmOptions::default()
    };
    Run::body(body).options(options).value()
}

fn token(opcode: OpCode, ty: &Entry<TypeDef>) -> Instruction {
    Instruction::new(opcode, Operand::Token(ty.clone().into()))
}

#[test]
fn a_cast_up_a_circular_chain_ends() {
    let f = forged();
    for target in [&f.unrelated, &f.other_interface] {
        // return new A() is <target> ? 1 : 0;
        let body = Emitter::build(|e| {
            e.emit(Instruction::newobj(ctor(&f.a)));
            e.emit(token(OpCode::Isinst, target));
            e.op(OpCode::Ldnull).op(OpCode::Cgt_Un).ret();
        });
        assert_eq!(run(&body), Some(Value::I32(0)));
    }
}

#[test]
fn the_text_of_a_circular_type_ends() {
    let mut f = forged();
    let concat = f
        .module
        .import_well_known_method(StringMethod::ConcatObj)
        .unwrap();
    // return string.Concat(new A());
    let body = Emitter::build(|e| {
        e.emit(Instruction::newobj(ctor(&f.a)));
        e.emit(Instruction::call(concat));
        e.ret();
    });
    assert_eq!(run(&body), Some(Value::Str("Cyc.A".into())));
}

#[test]
fn equality_of_circular_types_ends() {
    let mut f = forged();
    let object = f.module.corlib_type(SystemType::Object).unwrap();
    let index_of = f
        .module
        .import_well_known_method(ArrayMethod::IndexOfObject)
        .unwrap();
    // return Array.IndexOf(new object[] { new A() }, new A());
    let body = Emitter::build(|e| {
        e.ldc_i4(1).newarr(object).op(OpCode::Dup).ldc_i4(0);
        e.emit(Instruction::newobj(ctor(&f.a)));
        e.op(OpCode::Stelem_Ref);
        e.emit(Instruction::newobj(ctor(&f.a)));
        e.emit(Instruction::call(index_of));
        e.ret();
    });
    assert_eq!(run(&body), Some(Value::I32(-1)));
}

#[test]
fn is_subclass_of_up_a_circular_chain_ends() {
    let mut f = forged();
    let from_handle = f
        .module
        .import_well_known_method(TypeMethod::GetTypeFromHandle)
        .unwrap();
    let is_subclass_of = f
        .module
        .import_well_known_method(TypeMethod::IsSubclassOf)
        .unwrap();
    // typeof(A).IsSubclassOf(typeof(Unrelated)): the chain never reaches a
    // root, so there is no answer.
    let body = Emitter::build(|e| {
        e.emit(token(OpCode::Ldtoken, &f.a));
        e.emit(Instruction::call(from_handle.clone()));
        e.emit(token(OpCode::Ldtoken, &f.unrelated));
        e.emit(Instruction::call(from_handle));
        e.emit(Instruction::callvirt(is_subclass_of));
        e.ret();
    });
    assert_eq!(run(&body), None);
}
