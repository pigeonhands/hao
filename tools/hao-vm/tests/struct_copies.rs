//! A struct passed by value to a modeled BCL member is the member's own copy:
//! a `List<T>` keeps the struct as it was added, and `Array.Copy` of a
//! struct array copies each element rather than sharing it.

use hao::dotnet::il::Emitter;
use hao::prelude::well_known::{ArrayMethod, ListTMethod, SystemType};
use hao::prelude::*;
use hao_vm::{run_method, Value};

struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
    point: Entry<TypeDef>,
    x: Entry<Field>,
}

/// `struct Point { public int X; }`
fn fixture() -> Fixture {
    let mut module = Module::new("Copies", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let point = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "Copies",
        "Point",
        Some(value_type),
    ));
    let x = point.add_field(Field::new(
        FieldFlags::Public,
        "X",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let holder = module.add_static_class("Copies", "Holder").unwrap();
    Fixture {
        module,
        holder,
        point,
        x,
    }
}

impl Fixture {
    fn point_sig(&self) -> TypeSig {
        TypeSig::ValueType(TypeDefOrRef::TypeDef(self.point.clone()))
    }
}

#[test]
fn a_list_keeps_the_struct_as_it_was_added() {
    let mut f = fixture();
    let point = f.point_sig();
    let args = [point.clone()];
    let new_list = f
        .module
        .import_well_known_method_generic(ListTMethod::New, &args, &[])
        .unwrap();
    let add = f
        .module
        .import_well_known_method_generic(ListTMethod::Add, &args, &[])
        .unwrap();
    let get = f
        .module
        .import_well_known_method_generic(ListTMethod::GetItem, &args, &[])
        .unwrap();
    let x = f.x.clone();
    // var list = new List<Point>(); Point p = default; p.X = 1;
    // list.Add(p); p.X = 2; return list[0].X;
    let mut emit = Emitter::new();
    let list = emit.declare_local(TypeSig::OBJECT);
    let p = emit.declare_local(point.clone());
    let item = emit.declare_local(point);
    emit.newobj(new_list).stloc(list);
    emit.ldloca(p).ldc_i4(1).stfld(x.clone());
    emit.ldloc(list).ldloc(p).callvirt(add);
    emit.ldloca(p).ldc_i4(2).stfld(x.clone());
    emit.ldloc(list).ldc_i4(0).callvirt(get).stloc(item);
    emit.ldloca(item).ldfld(x).ret();
    let method = f.holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_body(emit.finish()),
    );
    assert_eq!(run_method(&method, &[]), Some(Value::I32(1)));
}

#[test]
fn array_copy_of_structs_copies_each_element() {
    let mut f = fixture();
    let copy = f
        .module
        .import_well_known_method(ArrayMethod::Copy)
        .unwrap();
    let point_type = TypeDefOrRef::TypeDef(f.point.clone());
    let x = f.x.clone();
    // var a = new Point[1]; var b = new Point[1]; a[0].X = 1;
    // Array.Copy(a, b, 1); a[0].X = 2; return b[0].X;
    let mut emit = Emitter::new();
    let a = emit.declare_local(TypeSig::OBJECT);
    let b = emit.declare_local(TypeSig::OBJECT);
    emit.ldc_i4(1).newarr(point_type.clone()).stloc(a);
    emit.ldc_i4(1).newarr(point_type.clone()).stloc(b);
    emit.ldloc(a).ldc_i4(0).ldelema(point_type.clone());
    emit.ldc_i4(1).stfld(x.clone());
    emit.ldloc(a).ldloc(b).ldc_i4(1).call(copy);
    emit.ldloc(a).ldc_i4(0).ldelema(point_type.clone());
    emit.ldc_i4(2).stfld(x.clone());
    emit.ldloc(b).ldc_i4(0).ldelema(point_type).ldfld(x).ret();
    let method = f.holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_body(emit.finish()),
    );
    assert_eq!(run_method(&method, &[]), Some(Value::I32(1)));
}
