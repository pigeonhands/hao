//! Calls reach the member they name: a member reference resolves by its
//! full signature (overloads by parameter type), and a virtual call on a
//! generic base reaches the override whose signature matches once the base's
//! type arguments are applied.

use hao::dotnet::entries::{MemberRef, MemberRefParent, TypeSpec};
use hao::dotnet::il::{Emitter, Instruction, MemberToken, OpCode};
use hao::dotnet::signature::MemberRefSig;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{run_method, Value};

fn module() -> Module {
    Module::new("Members", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// `class <ty><T>`'s member `name` with `signature`, referenced on
/// `<ty><type_args>`.
fn member_on(
    ty: &Entry<TypeDef>,
    type_args: Vec<TypeSig>,
    name: &str,
    signature: MemberRefSig,
) -> MemberToken {
    let parent = Entry::new(TypeSpec {
        signature: TypeSig::generic_class(TypeDefOrRef::TypeDef(ty.clone()), type_args),
        custom_attributes: Vec::new(),
    });
    MemberToken::MemberRef(Entry::new(MemberRef {
        parent: MemberRefParent::TypeSpec(parent),
        name: name.into(),
        signature,
        custom_attributes: Vec::new(),
    }))
}

fn generic_class(module: &mut Module, name: &str, base: TypeDefOrRef) -> Entry<TypeDef> {
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Members",
        name,
        Some(base),
    ));
    ty.add_generic_param(GenericParam::new(0, "T"));
    ty
}

#[test]
fn a_member_reference_resolves_the_overload_by_parameter_type() {
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let overloads = generic_class(&mut module, "Overloads`1", object);
    let constant = |value: i32| {
        Emitter::build(move |e| {
            e.ldc_i4(value).ret();
        })
    };
    // static int Pick(int x) => 1;  static int Pick(long x) => 2;
    overloads.add_method(
        Method::public_static(
            "Pick",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(constant(1)),
    );
    overloads.add_method(
        Method::public_static(
            "Pick",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT64]),
        )
        .with_body(constant(2)),
    );
    let pick_long = member_on(
        &overloads,
        vec![TypeSig::INT32],
        "Pick",
        MemberRefSig::Method(MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT64])),
    );
    let holder = module.add_static_class("Members", "Holder").unwrap();
    let call = holder.add_method(
        Method::public_static("Call", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.ldc_i8(5)
                    .emit(Instruction::new(OpCode::Call, pick_long.into()))
                    .ret();
            }),
        ),
    );
    assert_eq!(run_method(&call, &[]), Some(Value::I32(2)));
}

#[test]
fn an_override_of_a_generic_base_method_is_reached() {
    // class Base<T> { public virtual int M(T x) => 1; }
    // class Leaf : Base<int> { public override int M(int x) => 2; }
    // static int Call() => ((Base<int>)new Leaf()).M(0);
    let mut module = module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let base = generic_class(&mut module, "Base`1", object);
    let virtual_flags = MethodFlags::Public | MethodFlags::Virtual | MethodFlags::HideBySig;
    base.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ret();
    })));
    base.add_method(
        Method::new(
            virtual_flags | MethodFlags::NewSlot,
            "M",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::Var(0)]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(1).ret();
        })),
    );
    let base_of_int = TypeDefOrRef::TypeSpec(Entry::new(TypeSpec {
        signature: TypeSig::generic_class(
            TypeDefOrRef::TypeDef(base.clone()),
            vec![TypeSig::INT32],
        ),
        custom_attributes: Vec::new(),
    }));
    let leaf = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Members",
        "Leaf",
        Some(base_of_int),
    ));
    let leaf_ctor = leaf.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ret();
    })));
    leaf.add_method(
        Method::new(
            virtual_flags,
            "M",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(2).ret();
        })),
    );
    let base_m = member_on(
        &base,
        vec![TypeSig::INT32],
        "M",
        MemberRefSig::Method(MethodSig::new_instance(
            TypeSig::INT32,
            vec![TypeSig::Var(0)],
        )),
    );
    let holder = module.add_static_class("Members", "Holder").unwrap();
    let call = holder.add_method(
        Method::public_static("Call", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.newobj(leaf_ctor)
                    .ldc_i4(0)
                    .emit(Instruction::new(OpCode::Callvirt, base_m.into()))
                    .ret();
            }),
        ),
    );
    assert_eq!(run_method(&call, &[]), Some(Value::I32(2)));
}
