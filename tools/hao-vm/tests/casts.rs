//! `castclass` and `isinst` decide from the value's own type: a string, an
//! in-module object (through its base types and interfaces) or an array.

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::il::Emitter;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::value::ObjectState;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("Casts", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn instance(ty: &Entry<TypeDef>) -> Value {
    Value::Object(Rc::new(RefCell::new(ObjectState {
        ty: ty.clone(),
        fields: Vec::new(),
    })))
}

/// `static <ret> name(object o) { <body> }` on a fresh static class.
fn method(
    module: &mut Module,
    name: &str,
    ret: TypeSig,
    body: impl FnOnce(&mut Emitter) + 'static,
) -> Entry<Method> {
    let holder = module.add_static_class("Casts", name).unwrap();
    holder.add_method(
        Method::public_static(name, MethodSig::new_static(ret, vec![TypeSig::OBJECT]))
            .with_body(Emitter::build(body)),
    )
}

#[test]
fn a_call_returning_object_casts_to_string() {
    // static object Run(int id, object[] args) => "https://example.test";
    // static string Endpoint() => (string)Run(8, new object[0]);
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let string = module.corlib_type(SystemType::String).unwrap();
    let holder = module.add_static_class("Casts", "HaoVm").unwrap();
    let run = holder.add_method(
        Method::public_static(
            "Run",
            MethodSig::new_static(
                TypeSig::OBJECT,
                vec![TypeSig::INT32, TypeSig::SzArray(Box::new(TypeSig::OBJECT))],
            ),
        )
        .with_body(Emitter::build(|e| {
            e.ldstr("https://example.test").ret();
        })),
    );
    let endpoint = holder.add_method(
        Method::public_static("Endpoint", MethodSig::new_static(TypeSig::STRING, vec![]))
            .with_body(Emitter::build(move |e| {
                e.ldc_i4(8).ldc_i4(0).newarr(object);
                e.call(run).castclass(string).ret();
            })),
    );
    assert_eq!(
        run_method(&endpoint, &[]),
        Some(Value::Str("https://example.test".into()))
    );
}

#[test]
fn objects_cast_through_their_base_types_and_interfaces() {
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let marker = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Interface | TypeAttributes::Abstract,
        "Casts",
        "IMarker",
        None,
    ));
    let base = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Casts",
        "Base",
        Some(object.clone()),
    ));
    base.get_mut()
        .interfaces
        .push(InterfaceImpl::new(TypeDefOrRef::TypeDef(marker.clone())));
    let derived = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Casts",
        "Derived",
        Some(TypeDefOrRef::TypeDef(base.clone())),
    ));
    let other = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Casts",
        "Other",
        Some(object),
    ));

    // `o is T ? 1 : 0` for each target.
    let is = |module: &mut Module, name: &str, target: Entry<TypeDef>| {
        method(module, name, TypeSig::INT32, move |e| {
            let yes = e.label();
            e.ldarg(0).isinst(target).branch(OpCode::Brtrue, yes);
            e.ldc_i4(0).ret();
            e.mark(yes);
            e.ldc_i4(1).ret();
        })
    };
    let is_base = is(&mut module, "IsBase", base.clone());
    let is_marker = is(&mut module, "IsMarker", marker);
    let is_other = is(&mut module, "IsOther", other.clone());

    let d = instance(&derived);
    assert_eq!(
        run_method(&is_base, std::slice::from_ref(&d)),
        Some(Value::I32(1))
    );
    assert_eq!(
        run_method(&is_marker, std::slice::from_ref(&d)),
        Some(Value::I32(1))
    );
    assert_eq!(
        run_method(&is_other, std::slice::from_ref(&d)),
        Some(Value::I32(0))
    );
    assert_eq!(run_method(&is_base, &[Value::Null]), Some(Value::I32(0)));

    // `(Other)derived` throws InvalidCastException: the run stops.
    let to_other = method(&mut module, "ToOther", TypeSig::OBJECT, move |e| {
        e.ldarg(0).castclass(other).ret();
    });
    assert_eq!(run_method(&to_other, &[d]), None);
    assert_eq!(run_method(&to_other, &[Value::Null]), Some(Value::Null));
}

#[test]
fn strings_and_arrays_are_told_apart() {
    let mut module = module();
    let string = module.corlib_type(SystemType::String).unwrap();
    let as_string = method(&mut module, "AsString", TypeSig::STRING, move |e| {
        e.ldarg(0).isinst(string).ret();
    });
    let ints = Value::array(Some(TypeSig::INT32), vec![Value::I32(1)]);
    assert_eq!(run_method(&as_string, &[ints]), Some(Value::Null));
    assert_eq!(
        run_method(&as_string, &[Value::Str("s".into())]),
        Some(Value::Str("s".into()))
    );
}
