//! Value types and typed pointers: a struct is copied when assigned, and
//! `ldobj`/`stobj`/`cpobj` read and write through any kind of pointer.

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("Indirect", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// `public struct Point { public int X; }`.
fn point(module: &mut Module) -> (Entry<TypeDef>, Entry<Field>) {
    let valuetype = module.corlib_type(SystemType::ValueType).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "Indirect",
        "Point",
        Some(valuetype),
    ));
    let x = ty.add_field(Field::new(
        FieldFlags::Public,
        "X",
        FieldSig { ty: TypeSig::INT32 },
    ));
    (ty, x)
}

fn point_sig(ty: &Entry<TypeDef>) -> TypeSig {
    TypeSig::value_type(TypeDefOrRef::TypeDef(ty.clone()))
}

/// `static <ret> name() { <body> }`.
fn method(
    module: &mut Module,
    name: &str,
    ret: TypeSig,
    body: impl FnOnce(&mut Emitter) + 'static,
) -> Entry<Method> {
    let holder = module.add_static_class("Indirect", name).unwrap();
    holder.add_method(
        Method::public_static(name, MethodSig::new_static(ret, vec![]))
            .with_body(Emitter::build(body)),
    )
}

/// `Point a = default; a.X = 1;` into a fresh local, returning its index.
fn local_point(e: &mut Emitter, ty: &Entry<TypeDef>, x: &Entry<Field>, value: i32) -> u16 {
    let local = e.declare_local(point_sig(ty));
    e.ldloca(local).initobj(TypeDefOrRef::TypeDef(ty.clone()));
    e.ldloca(local).ldc_i4(value).stfld(x.clone());
    local
}

#[test]
fn assigning_a_struct_copies_it() {
    // Point a = {X=1}; Point b = a; b.X = 5; return a.X;
    let mut module = module();
    let (ty, x) = point(&mut module);
    let m = method(&mut module, "Assign", TypeSig::INT32, move |e| {
        let a = local_point(e, &ty, &x, 1);
        let b = e.declare_local(point_sig(&ty));
        e.ldloc(a).stloc(b);
        e.ldloca(b).ldc_i4(5).stfld(x.clone());
        e.ldloca(a).ldfld(x).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(1)));
}

#[test]
fn a_struct_passed_by_value_is_a_copy() {
    // static void Bump(Point p) { p.X = 9; }   Point a = {X=1}; Bump(a); return a.X;
    let mut module = module();
    let (ty, x) = point(&mut module);
    let holder = module.add_static_class("Indirect", "Callee").unwrap();
    let x2 = x.clone();
    let bump = holder.add_method(
        Method::public_static(
            "Bump",
            MethodSig::new_static(TypeSig::VOID, vec![point_sig(&ty)]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarga(0).ldc_i4(9).stfld(x2).ret();
        })),
    );
    let m = method(&mut module, "ByValue", TypeSig::INT32, move |e| {
        let a = local_point(e, &ty, &x, 1);
        e.ldloc(a).call(bump);
        e.ldloca(a).ldfld(x).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(1)));
}

#[test]
fn ldobj_reads_a_copy_and_stobj_writes_through_the_pointer() {
    // Point a = {X=1}; Point b = *(&a) /* ldobj */; b.X = 7;
    // *(&a) = b /* stobj */; return a.X * 10 + b.X;  -> 77 after the store
    let mut module = module();
    let (ty, x) = point(&mut module);
    let m = method(&mut module, "Obj", TypeSig::INT32, move |e| {
        let token = TypeDefOrRef::TypeDef(ty.clone());
        let a = local_point(e, &ty, &x, 1);
        let b = e.declare_local(point_sig(&ty));
        e.ldloca(a).ldobj(token.clone()).stloc(b);
        e.ldloca(b).ldc_i4(7).stfld(x.clone());
        // Before the store `a` is untouched: a.X * 100 is 100.
        e.ldloca(a).ldfld(x.clone()).ldc_i4(100).op(OpCode::Mul);
        e.ldloca(a).ldloc(b).stobj(token);
        e.ldloca(a).ldfld(x.clone()).ldc_i4(10).op(OpCode::Mul);
        e.op(OpCode::Add);
        e.ldloca(b).ldfld(x).op(OpCode::Add).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(100 + 70 + 7)));
}

#[test]
fn ldobj_and_stobj_of_a_primitive_through_an_array_element() {
    // int[] a = {3}; *(&a[0]) = *(&a[0]) + 4; return a[0];
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let m = method(&mut module, "Prim", TypeSig::INT32, move |e| {
        let array = e.declare_local(TypeSig::sz_array(TypeSig::INT32));
        e.ldc_i4(1).newarr(int.clone()).stloc(array);
        e.ldloc(array).ldc_i4(0).ldc_i4(3).op(OpCode::Stelem_I4);
        e.ldloc(array).ldc_i4(0).ldelema(int.clone());
        e.ldloc(array).ldc_i4(0).ldelema(int.clone());
        e.ldobj(int.clone()).ldc_i4(4).op(OpCode::Add);
        e.stobj(int);
        e.ldloc(array).ldc_i4(0).op(OpCode::Ldelem_I4).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(7)));
}

#[test]
fn boxing_a_struct_boxes_a_copy() {
    // Point a = {X=1}; object o = a; a.X = 5; return ((Point)o).X * 10 + a.X;
    let mut module = module();
    let (ty, x) = point(&mut module);
    let m = method(&mut module, "Box", TypeSig::INT32, move |e| {
        let token = TypeDefOrRef::TypeDef(ty.clone());
        let a = local_point(e, &ty, &x, 1);
        let o = e.declare_local(TypeSig::OBJECT);
        e.ldloc(a).box_(token.clone()).stloc(o);
        e.ldloca(a).ldc_i4(5).stfld(x.clone());
        let unboxed = e.declare_local(point_sig(&ty));
        e.ldloc(o).unbox_any(token).stloc(unboxed);
        e.ldloca(unboxed)
            .ldfld(x.clone())
            .ldc_i4(10)
            .op(OpCode::Mul);
        e.ldloca(a).ldfld(x).op(OpCode::Add).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(15)));
}

#[test]
fn cpobj_copies_between_pointers() {
    // Point a = {X=3}, b = {X=0}; cpobj(&b, &a); a.X = 9; return b.X;
    let mut module = module();
    let (ty, x) = point(&mut module);
    let m = method(&mut module, "Cp", TypeSig::INT32, move |e| {
        let token = TypeDefOrRef::TypeDef(ty.clone());
        let a = local_point(e, &ty, &x, 3);
        let b = local_point(e, &ty, &x, 0);
        e.ldloca(b).ldloca(a);
        e.emit(hao::dotnet::il::Instruction::new(
            OpCode::Cpobj,
            hao::dotnet::il::Operand::Token(token.into()),
        ));
        e.ldloca(a).ldc_i4(9).stfld(x.clone());
        e.ldloca(b).ldfld(x).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(3)));
}

#[test]
fn stobj_through_a_static_fields_address() {
    // static int S; *(&S) = 42; return S;
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let holder = module.add_static_class("Indirect", "Statics").unwrap();
    let s = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "S",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let m = method(&mut module, "St", TypeSig::INT32, move |e| {
        e.emit(hao::dotnet::il::Instruction::new(
            OpCode::Ldsflda,
            hao::dotnet::il::Operand::Token(s.clone().into()),
        ));
        e.ldc_i4(42).stobj(int);
        e.ldsfld(s).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(42)));
}

#[test]
fn unbox_points_into_the_box() {
    // object o = (Point){X=4}; ((Point)o).X via unbox; then write through the box:
    // unbox(o).X = 6 (legal IL); return unbox(o).X * 10 + original.X;
    let mut module = module();
    let (ty, x) = point(&mut module);
    let m = method(&mut module, "Unbox", TypeSig::INT32, move |e| {
        let token = TypeDefOrRef::TypeDef(ty.clone());
        let a = local_point(e, &ty, &x, 4);
        let o = e.declare_local(TypeSig::OBJECT);
        e.ldloc(a).box_(token.clone()).stloc(o);
        e.ldloc(o).unbox(token.clone()).ldc_i4(6).stfld(x.clone());
        e.ldloc(o)
            .unbox(token)
            .ldfld(x.clone())
            .ldc_i4(10)
            .op(OpCode::Mul);
        e.ldloca(a).ldfld(x).op(OpCode::Add).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(64)));
}

#[test]
fn unbox_of_a_scalar_reads_and_checks_the_type() {
    // object o = 7; return *(int*)unbox(o) + 1;  and unbox as long throws.
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let long = module.corlib_type(SystemType::Int64).unwrap();
    let invalid_cast = module
        .corlib_type(SystemType::InvalidCastException)
        .unwrap();
    let int2 = int.clone();
    let read = method(&mut module, "Read", TypeSig::INT32, move |e| {
        e.ldc_i4(7).box_(int.clone()).unbox(int.clone()).ldobj(int);
        e.ldc_i4(1).op(OpCode::Add).ret();
    });
    assert_eq!(run_method(&read, &[]), Some(Value::I32(8)));
    let wrong = method(&mut module, "Wrong", TypeSig::INT32, move |e| {
        let result = e.declare_local(TypeSig::INT32);
        e.try_catch(
            invalid_cast,
            |e| {
                e.ldc_i4(7).box_(int2).unbox(long).op(OpCode::Pop);
                e.ldc_i4(0).stloc(result);
            },
            |e| {
                e.pop().ldc_i4(-1).stloc(result);
            },
        );
        e.ldloc(result).ret();
    });
    assert_eq!(run_method(&wrong, &[]), Some(Value::I32(-1)));
}
