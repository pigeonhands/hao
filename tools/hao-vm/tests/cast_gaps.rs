//! `castclass object` on a box, `isinst` on a bare scalar standing for a
//! boxed one, and the elements of a new array of a `long`-backed enum.

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("Casts", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn method(
    holder: &Entry<TypeDef>,
    ret: TypeSig,
    params: Vec<TypeSig>,
    body: impl FnOnce(&mut Emitter),
) -> Entry<Method> {
    holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(ret, params))
            .with_body(Emitter::build(body)),
    )
}

#[test]
fn castclass_object_keeps_a_box() {
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let holder = module.add_static_class("Casts", "Holder").unwrap();
    // return (int)(object)(object)5;
    let entry = method(&holder, TypeSig::INT32, vec![], |e| {
        e.ldc_i4(5)
            .box_(int.clone())
            .castclass(object)
            .unbox_any(int)
            .ret();
    });
    assert_eq!(run_method(&entry, &[]), Some(Value::I32(5)));
}

#[test]
fn isinst_on_a_bare_scalar_keeps_its_value() {
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let holder = module.add_static_class("Casts", "Holder").unwrap();
    // static int Entry(object o) => o is int i ? i : -1;
    let entry = method(&holder, TypeSig::INT32, vec![TypeSig::OBJECT], |e| {
        let miss = e.label();
        e.ldarg(0).isinst(int.clone()).branch(OpCode::Brfalse, miss);
        e.ldarg(0).isinst(int.clone()).unbox_any(int).ret();
        e.mark(miss);
        e.ldc_i4(-1).ret();
    });
    assert_eq!(run_method(&entry, &[Value::I32(7)]), Some(Value::I32(7)));
    assert_eq!(run_method(&entry, &[Value::I32(0)]), Some(Value::I32(0)));
}

#[test]
fn a_long_backed_enum_array_holds_long_zeros() {
    let mut module = module();
    let enum_type = module.corlib_type(SystemType::Enum).unwrap();
    let wide = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "Casts",
        "Wide",
        Some(enum_type),
    ));
    wide.add_field(Field::new(
        FieldFlags::Public | FieldFlags::SpecialName | FieldFlags::RTSpecialName,
        "value__",
        FieldSig { ty: TypeSig::INT64 },
    ));
    let holder = module.add_static_class("Casts", "Holder").unwrap();
    let wide_type = TypeDefOrRef::TypeDef(wide);
    // return new Wide[2];
    let entry = method(&holder, TypeSig::OBJECT, vec![], |e| {
        e.ldc_i4(2).newarr(wide_type).ret();
    });
    let Some(Value::Array(array)) = run_method(&entry, &[]) else {
        panic!("not an array");
    };
    assert_eq!(array.borrow().items, vec![Value::I64(0), Value::I64(0)]);
}
