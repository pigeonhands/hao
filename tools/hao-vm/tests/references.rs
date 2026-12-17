//! `ceq`, `cgt.un`, `beq` and `bne.un` on references: by identity, as the
//! runtime compares two object references.

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("References", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// `static int name() { <body> }`.
fn method(
    module: &mut Module,
    name: &str,
    body: impl FnOnce(&mut Emitter) + 'static,
) -> Entry<Method> {
    let holder = module.add_static_class("References", name).unwrap();
    holder.add_method(
        Method::public_static(name, MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_body(Emitter::build(body)),
    )
}

#[test]
fn two_boxes_of_the_same_value_are_different_objects() {
    // return (object)1 == (object)1;
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let m = method(&mut module, "TwoBoxes", move |e| {
        e.ldc_i4(1).box_(int.clone());
        e.ldc_i4(1).box_(int);
        e.op(OpCode::Ceq).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(0)));
}

#[test]
fn a_box_is_the_same_object_as_itself() {
    // object o = 1; return o == o;
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let m = method(&mut module, "OneBox", move |e| {
        let o = e.declare_local(TypeSig::OBJECT);
        e.ldc_i4(1).box_(int).stloc(o);
        e.ldloc(o).ldloc(o).op(OpCode::Ceq).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(1)));
}

#[test]
fn not_null_compiles_to_cgt_un() {
    // object o = 0; return (o != null) + 2 * (null != null);
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let m = method(&mut module, "NotNull", move |e| {
        e.ldc_i4(0).box_(int);
        e.op(OpCode::Ldnull).op(OpCode::Cgt_Un);
        e.op(OpCode::Ldnull).op(OpCode::Ldnull).op(OpCode::Cgt_Un);
        e.ldc_i4(2).op(OpCode::Mul).op(OpCode::Add).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(1)));
}

#[test]
fn beq_on_two_arrays_falls_through() {
    // return new int[1] == new int[1] ? 1 : 0;   (as a beq)
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let m = method(&mut module, "Arrays", move |e| {
        let same = e.label();
        e.ldc_i4(1).newarr(int.clone());
        e.ldc_i4(1).newarr(int);
        e.branch(OpCode::Beq, same);
        e.ldc_i4(0).ret();
        e.mark(same);
        e.ldc_i4(1).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(0)));
}

#[test]
fn two_equal_strings_are_not_known_to_be_one_object() {
    // Whether they are depends on interning, so the run doesn't fold.
    let mut module = module();
    let m = method(&mut module, "Strings", |e| {
        e.ldstr("a").ldstr("a").op(OpCode::Ceq).ret();
    });
    assert_eq!(run_method(&m, &[]), None);
}
