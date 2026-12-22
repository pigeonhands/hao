//! Virtual dispatch: a `callvirt` runs the override for the receiver's own
//! type, through base types, interfaces, `newslot` hiding and in-module
//! overrides of BCL virtuals.

use hao::dotnet::entries::{AssemblyRef, ResolutionScope, TypeRef};
use hao::dotnet::il::{Emitter, MemberToken, OpCode};
use hao::dotnet::signature::SignatureFlags;
use hao::prelude::well_known::{ExceptionMethod, ObjectMethod, SystemType};
use hao::prelude::*;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("Dispatch", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn class(module: &mut Module, name: &str, base: TypeDefOrRef) -> Entry<TypeDef> {
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Dispatch",
        name,
        Some(base),
    ));
    ty.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).op(OpCode::Pop).ret();
    })));
    ty
}

fn ctor(ty: &Entry<TypeDef>) -> Entry<Method> {
    ty.get()
        .methods
        .iter()
        .find(|m| m.get().is_ctor())
        .unwrap()
        .clone()
}

/// A virtual instance method returning a constant; `flags` adds `NewSlot`,
/// `Final` or `Abstract` (which drops the body).
fn virtual_method(
    ty: &Entry<TypeDef>,
    name: &str,
    ret: TypeSig,
    flags: MethodFlags,
    body: impl FnOnce(&mut Emitter) + 'static,
) -> Entry<Method> {
    let method = Method::new(
        MethodFlags::Public | MethodFlags::Virtual | MethodFlags::HideBySig | flags,
        name,
        MethodSig::new_instance(ret, vec![]),
    );
    ty.add_method(if flags.contains(MethodFlags::Abstract) {
        method
    } else {
        method.with_body(Emitter::build(body))
    })
}

/// `static <ret> Call() { return new <ty>().<callee>(); }`, as a `callvirt`.
fn call_on(
    module: &mut Module,
    name: &str,
    ty: &Entry<TypeDef>,
    callee: impl Into<MemberToken>,
    ret: TypeSig,
) -> Entry<Method> {
    let (ctor, callee) = (ctor(ty), callee.into());
    let holder = module.add_static_class("Dispatch", name).unwrap();
    holder.add_method(
        Method::public_static(name, MethodSig::new_static(ret, vec![])).with_body(Emitter::build(
            move |e| {
                e.newobj(ctor).callvirt(callee).ret();
            },
        )),
    )
}

#[test]
fn a_call_through_the_base_runs_the_override() {
    // abstract class Shape { abstract int Sides(); }
    // class Square : Shape { override int Sides() => 4; }
    // class Odd : Square { new virtual int Sides() => 99; }
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let shape = class(&mut module, "Shape", object);
    let sides = virtual_method(
        &shape,
        "Sides",
        TypeSig::INT32,
        MethodFlags::Abstract,
        |_| {},
    );
    let square = class(&mut module, "Square", TypeDefOrRef::TypeDef(shape.clone()));
    let square_sides = virtual_method(
        &square,
        "Sides",
        TypeSig::INT32,
        MethodFlags::empty(),
        |e| {
            e.ldc_i4(4).ret();
        },
    );
    let odd = class(&mut module, "Odd", TypeDefOrRef::TypeDef(square.clone()));
    let odd_sides = virtual_method(&odd, "Sides", TypeSig::INT32, MethodFlags::NewSlot, |e| {
        e.ldc_i4(99).ret();
    });

    let on_square = call_on(
        &mut module,
        "OnSquare",
        &square,
        sides.clone(),
        TypeSig::INT32,
    );
    assert_eq!(run_method(&on_square, &[]), Some(Value::I32(4)));
    // `Odd.Sides` starts a slot of its own, so through `Shape` or `Square` an
    // `Odd` still answers 4, and only a call naming `Odd.Sides` reaches 99.
    let through_shape = call_on(&mut module, "ThroughShape", &odd, sides, TypeSig::INT32);
    assert_eq!(run_method(&through_shape, &[]), Some(Value::I32(4)));
    let through_square = call_on(
        &mut module,
        "ThroughSquare",
        &odd,
        square_sides,
        TypeSig::INT32,
    );
    assert_eq!(run_method(&through_square, &[]), Some(Value::I32(4)));
    let own = call_on(&mut module, "Own", &odd, odd_sides, TypeSig::INT32);
    assert_eq!(run_method(&own, &[]), Some(Value::I32(99)));
}

#[test]
fn an_interface_call_runs_the_implementation() {
    // interface IShape { int Sides(); }
    // class Triangle : IShape { public int Sides() => 3; }
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ishape = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Interface | TypeAttributes::Abstract,
        "Dispatch",
        "IShape",
        None,
    ));
    let sides = virtual_method(
        &ishape,
        "Sides",
        TypeSig::INT32,
        MethodFlags::NewSlot | MethodFlags::Abstract,
        |_| {},
    );
    let triangle = class(&mut module, "Triangle", object);
    triangle
        .get_mut()
        .interfaces
        .push(InterfaceImpl::new(TypeDefOrRef::TypeDef(ishape)));
    virtual_method(
        &triangle,
        "Sides",
        TypeSig::INT32,
        MethodFlags::NewSlot | MethodFlags::Final,
        |e| {
            e.ldc_i4(3).ret();
        },
    );
    let m = call_on(&mut module, "Sides", &triangle, sides, TypeSig::INT32);
    assert_eq!(run_method(&m, &[]), Some(Value::I32(3)));
}

#[test]
fn in_module_overrides_of_bcl_virtuals_run() {
    // class Named { override string ToString() => "named"; }
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let named = class(&mut module, "Named", object);
    virtual_method(
        &named,
        "ToString",
        TypeSig::STRING,
        MethodFlags::empty(),
        |e| {
            e.ldstr("named").ret();
        },
    );
    let to_string = module
        .import_well_known_method(ObjectMethod::ToString)
        .unwrap();
    let m = call_on(&mut module, "Render", &named, to_string, TypeSig::STRING);
    assert_eq!(run_method(&m, &[]), Some(Value::Str("named".into())));

    // class Custom : Exception { override string Message => "custom"; }
    let exception = module.corlib_type(SystemType::Exception).unwrap();
    let custom = class(&mut module, "Custom", exception);
    virtual_method(
        &custom,
        "get_Message",
        TypeSig::STRING,
        MethodFlags::empty(),
        |e| {
            e.ldstr("custom").ret();
        },
    );
    let message = module
        .import_well_known_method(ExceptionMethod::GetMessage)
        .unwrap();
    let m = call_on(&mut module, "Message", &custom, message, TypeSig::STRING);
    assert_eq!(run_method(&m, &[]), Some(Value::Str("custom".into())));
}

/// A virtual instance method taking `params` and returning `value`.
fn virtual_taking(
    ty: &Entry<TypeDef>,
    name: &str,
    signature: MethodSig,
    value: i32,
) -> Entry<Method> {
    ty.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Virtual | MethodFlags::HideBySig,
            name,
            signature,
        )
        .with_body(Emitter::build(move |e| {
            e.ldc_i4(value).ret();
        })),
    )
}

#[test]
fn an_override_naming_a_parameter_type_by_reference_overrides() {
    // class Token {}
    // class Base { virtual int Take(Token t) => 1; }
    // class Derived : Base { override int Take(Token t) => 2; }
    // with Derived's `Token` written as a TypeRef to the in-module TypeDef.
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let token = class(&mut module, "Token", object.clone());
    let token_by_reference = TypeDefOrRef::TypeRef(Entry::new(TypeRef::new(
        ResolutionScope::AssemblyRef(Entry::new(AssemblyRef {
            name: "Dispatch".into(),
            ..Default::default()
        })),
        "Dispatch",
        "Token",
    )));
    let base = class(&mut module, "Base", object);
    let take = virtual_taking(
        &base,
        "Take",
        MethodSig::new_instance(
            TypeSig::INT32,
            vec![TypeSig::class(TypeDefOrRef::TypeDef(token))],
        ),
        1,
    );
    let derived = class(&mut module, "Derived", TypeDefOrRef::TypeDef(base));
    virtual_taking(
        &derived,
        "Take",
        MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::class(token_by_reference)]),
        2,
    );
    let derived_ctor = ctor(&derived);
    let holder = module.add_static_class("Dispatch", "Calls").unwrap();
    let call = holder.add_method(
        Method::public_static("Call", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.newobj(derived_ctor).ldnull().callvirt(take).ret();
            }),
        ),
    );
    assert_eq!(run_method(&call, &[]), Some(Value::I32(2)));
}

#[test]
fn a_generic_method_of_the_same_name_does_not_override() {
    // class Base { virtual int Pick() => 1; }
    // class Derived : Base { virtual int Pick<T>() => 2; }
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let base = class(&mut module, "Base", object);
    let pick = virtual_taking(
        &base,
        "Pick",
        MethodSig::new_instance(TypeSig::INT32, vec![]),
        1,
    );
    let derived = class(&mut module, "Derived", TypeDefOrRef::TypeDef(base));
    let mut generic = MethodSig::new_instance(TypeSig::INT32, vec![]);
    generic.flags |= SignatureFlags::GENERIC;
    generic.generic_param_count = 1;
    virtual_taking(&derived, "Pick", generic, 2);
    let call = call_on(&mut module, "Call", &derived, pick, TypeSig::INT32);
    assert_eq!(run_method(&call, &[]), Some(Value::I32(1)));
}

#[test]
fn one_call_site_dispatches_on_each_receiver_s_own_type() {
    // class Shape { virtual int Sides() => 0; }
    // class Square : Shape { override int Sides() => 4; }
    // class Triangle : Shape { override int Sides() => 3; }
    // static int Count(Shape s) => s.Sides();
    // static int Call() => Count(new Square()) * 100 + Count(new Triangle())
    //     + Count(new Square()) * 10000;
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let shape = class(&mut module, "Shape", object);
    let sides = |ty: &Entry<TypeDef>, count: i32| {
        virtual_method(
            ty,
            "Sides",
            TypeSig::INT32,
            MethodFlags::empty(),
            move |e| {
                e.ldc_i4(count).ret();
            },
        )
    };
    let shape_sides = sides(&shape, 0);
    let square = class(&mut module, "Square", TypeDefOrRef::TypeDef(shape.clone()));
    sides(&square, 4);
    let triangle = class(
        &mut module,
        "Triangle",
        TypeDefOrRef::TypeDef(shape.clone()),
    );
    sides(&triangle, 3);
    let holder = module.add_static_class("Dispatch", "Holder").unwrap();
    let count = holder.add_method(
        Method::public_static(
            "Count",
            MethodSig::new_static(
                TypeSig::INT32,
                vec![TypeSig::class(TypeDefOrRef::TypeDef(shape))],
            ),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0).callvirt(shape_sides).ret();
        })),
    );
    let (new_square, new_triangle) = (ctor(&square), ctor(&triangle));
    let call = holder.add_method(
        Method::public_static("Call", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.newobj(new_square.clone()).call(count.clone());
                e.ldc_i4(100).op(OpCode::Mul);
                e.newobj(new_triangle).call(count.clone()).op(OpCode::Add);
                e.newobj(new_square).call(count);
                e.ldc_i4(10_000).op(OpCode::Mul).op(OpCode::Add).ret();
            }),
        ),
    );
    assert_eq!(run_method(&call, &[]), Some(Value::I32(40_403)));
}

#[test]
fn a_generic_virtual_method_dispatches_to_its_override() {
    // class Base { virtual int Pick<T>() => 1; }
    // class Derived : Base { override int Pick<T>() => 2; }
    // return ((Base)new Derived()).Pick<int>();
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let base = class(&mut module, "Base", object);
    let derived = class(&mut module, "Derived", TypeDefOrRef::TypeDef(base.clone()));
    let generic = |ty: &Entry<TypeDef>, flags: MethodFlags, value: i32| {
        let mut signature = MethodSig::new_instance(TypeSig::INT32, vec![]);
        signature.generic_param_count = 1;
        let method = ty.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::Virtual | MethodFlags::HideBySig | flags,
                "Pick",
                signature,
            )
            .with_body(Emitter::build(|e| {
                e.ldc_i4(value).ret();
            })),
        );
        method.add_generic_param(GenericParam::new(0, "T"));
        method
    };
    let pick = generic(&base, MethodFlags::NewSlot, 1);
    generic(&derived, MethodFlags::empty(), 2);
    let pick_of_int = Entry::new(MethodSpec {
        method: MethodDefOrRef::Method(pick),
        instantiation: vec![TypeSig::INT32],
        custom_attributes: Vec::new(),
    });
    let on_derived = call_on(
        &mut module,
        "OnDerived",
        &derived,
        MemberToken::MethodSpec(pick_of_int.clone()),
        TypeSig::INT32,
    );
    assert_eq!(run_method(&on_derived, &[]), Some(Value::I32(2)));
    let on_base = call_on(
        &mut module,
        "OnBase",
        &base,
        MemberToken::MethodSpec(pick_of_int),
        TypeSig::INT32,
    );
    assert_eq!(run_method(&on_base, &[]), Some(Value::I32(1)));
}
