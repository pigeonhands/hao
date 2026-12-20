//! `constrained. T` calls: on a reference type, a value type implementing the
//! method (run in place), and a value type inheriting it (run on a box).

use hao::dotnet::il::{Emitter, Instruction, MemberToken, OpCode, Operand};
use hao::prelude::well_known::{ObjectMethod, SystemType};
use hao::prelude::*;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("Constrained", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// `static <ret> name() { <body> }`.
fn method(
    module: &mut Module,
    name: &str,
    ret: TypeSig,
    body: impl FnOnce(&mut Emitter) + 'static,
) -> Entry<Method> {
    let holder = module.add_static_class("Constrained", name).unwrap();
    holder.add_method(
        Method::public_static(name, MethodSig::new_static(ret, vec![]))
            .with_body(Emitter::build(body)),
    )
}

/// `public virtual <ret> name() { <body> }` on `ty`, with extra `flags`.
fn virtual_method(
    ty: &Entry<TypeDef>,
    name: &str,
    ret: TypeSig,
    flags: MethodFlags,
    body: impl FnOnce(&mut Emitter) + 'static,
) -> Entry<Method> {
    let flags = MethodFlags::Public | MethodFlags::Virtual | MethodFlags::HideBySig | flags;
    let mut method = Method::new(flags, name, MethodSig::new_instance(ret, vec![]));
    if !flags.contains(MethodFlags::Abstract) {
        method = method.with_body(Emitter::build(body));
    }
    ty.add_method(method)
}

fn constrained(e: &mut Emitter, ty: impl Into<MemberToken>) {
    e.emit(Instruction::new(
        OpCode::Constrained,
        Operand::Token(ty.into()),
    ));
}

/// `public struct <name> { public int N; }`.
fn structure(module: &mut Module, name: &str) -> (Entry<TypeDef>, Entry<Field>) {
    let valuetype = module.corlib_type(SystemType::ValueType).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed,
        "Constrained",
        name,
        Some(valuetype),
    ));
    let n = ty.add_field(Field::new(
        FieldFlags::Public,
        "N",
        FieldSig { ty: TypeSig::INT32 },
    ));
    (ty, n)
}

#[test]
fn a_primitive_is_boxed_for_an_inherited_virtual() {
    // int x = 42; return x.ToString();
    let mut module = module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let to_string = module
        .import_well_known_method(ObjectMethod::ToString)
        .unwrap();
    let m = method(&mut module, "Int", TypeSig::STRING, move |e| {
        let x = e.declare_local(TypeSig::INT32);
        e.ldc_i4(42).stloc(x).ldloca(x);
        constrained(e, int);
        e.callvirt(to_string).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::Str("42".into())));
}

#[test]
fn a_struct_implementation_runs_on_the_value_in_place() {
    // interface IBump { void Bump(); }
    // struct Counter : IBump { int N; public void Bump() => N++; }
    // Counter c = default; c.Bump(); c.Bump(); /* both through constrained. */ return c.N;
    let mut module = module();
    let ibump = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Interface | TypeAttributes::Abstract,
        "Constrained",
        "IBump",
        None,
    ));
    let bump = virtual_method(
        &ibump,
        "Bump",
        TypeSig::VOID,
        MethodFlags::NewSlot | MethodFlags::Abstract,
        |_| {},
    );
    let (counter, n) = structure(&mut module, "Counter");
    counter
        .get_mut()
        .interfaces
        .push(InterfaceImpl::new(TypeDefOrRef::TypeDef(ibump)));
    let n2 = n.clone();
    virtual_method(
        &counter,
        "Bump",
        TypeSig::VOID,
        MethodFlags::NewSlot | MethodFlags::Final,
        move |e| {
            e.ldarg(0)
                .ldarg(0)
                .ldfld(n2.clone())
                .ldc_i4(1)
                .op(OpCode::Add);
            e.stfld(n2).ret();
        },
    );
    let m = method(&mut module, "Bump", TypeSig::INT32, move |e| {
        let token = TypeDefOrRef::TypeDef(counter.clone());
        let c = e.declare_local(TypeSig::value_type(token.clone()));
        e.ldloca(c).initobj(token.clone());
        for _ in 0..2 {
            e.ldloca(c);
            constrained(e, token.clone());
            e.callvirt(bump.clone());
        }
        e.ldloca(c).ldfld(n).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::I32(2)));
}

#[test]
fn a_struct_override_and_an_inherited_to_string() {
    // struct Named { override string ToString() => "named"; }  -> "named"
    // struct Plain { }                                         -> "Constrained.Plain"
    let mut module = module();
    let to_string = module
        .import_well_known_method(ObjectMethod::ToString)
        .unwrap();
    let (named, _) = structure(&mut module, "Named");
    virtual_method(
        &named,
        "ToString",
        TypeSig::STRING,
        MethodFlags::empty(),
        |e| {
            e.ldstr("named").ret();
        },
    );
    let (plain, _) = structure(&mut module, "Plain");
    for (ty, expected) in [(named, "named"), (plain, "Constrained.Plain")] {
        let to_string = to_string.clone();
        let name = ty.get().name.clone();
        let m = method(&mut module, &name, TypeSig::STRING, move |e| {
            let token = TypeDefOrRef::TypeDef(ty.clone());
            let local = e.declare_local(TypeSig::value_type(token.clone()));
            e.ldloca(local).initobj(token.clone()).ldloca(local);
            constrained(e, token);
            e.callvirt(to_string).ret();
        });
        assert_eq!(run_method(&m, &[]), Some(Value::Str(expected.into())));
    }
}

#[test]
fn a_reference_type_is_dereferenced() {
    // string s = "hi"; return s.ToString();  through constrained. string
    let mut module = module();
    let string = module.corlib_type(SystemType::String).unwrap();
    let to_string = module
        .import_well_known_method(ObjectMethod::ToString)
        .unwrap();
    let m = method(&mut module, "Str", TypeSig::STRING, move |e| {
        let s = e.declare_local(TypeSig::STRING);
        e.ldstr("hi").stloc(s).ldloca(s);
        constrained(e, string);
        e.callvirt(to_string).ret();
    });
    assert_eq!(run_method(&m, &[]), Some(Value::Str("hi".into())));
}
