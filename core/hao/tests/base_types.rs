//! Walking a type's base types, including through generic instances and
//! through `Extends` cycles only forged metadata has.

use hao::dotnet::entries::{MemberRefParent, TypeSpec};
use hao::prelude::{well_known::SystemType, *};

fn class(module: &mut Module, name: &str, extends: Option<TypeDefOrRef>) -> Entry<TypeDef> {
    module.add_type(TypeDef::new(TypeAttributes::Public, "NS", name, extends))
}

fn names(bases: impl Iterator<Item = (Entry<TypeDef>, Vec<TypeSig>)>) -> Vec<String> {
    bases.map(|(base, _)| base.get().name.clone()).collect()
}

#[test]
fn a_forged_extends_cycle_terminates() {
    let mut module = Module::new("Cycle", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let a = class(&mut module, "A", None);
    let b = class(&mut module, "B", Some(TypeDefOrRef::TypeDef(a.clone())));
    let c = class(&mut module, "C", Some(TypeDefOrRef::TypeDef(b.clone())));
    a.get_mut().extends = Some(TypeDefOrRef::TypeDef(b.clone()));

    let loaded = Module::from_bytes(&module.write().unwrap()).unwrap();
    let find = |name: &str| loaded.find_type(("NS", name)).unwrap();
    assert_eq!(names(find("A").base_types()), ["B"]);
    assert_eq!(names(find("B").base_types()), ["A"]);
    assert_eq!(names(find("C").base_types()), ["B", "A"]);

    // A type extending itself has no base to walk to.
    c.get_mut().extends = Some(TypeDefOrRef::TypeDef(c.clone()));
    assert!(names(c.base_types()).is_empty());
}

#[test]
fn generic_bases_carry_the_arguments_each_level_passes_up() {
    let mut module = Module::new("Generic", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    // class Base<T, U>; class Mid<T> : Base<T[], string>; class Leaf : Mid<int>
    let base = class(&mut module, "Base`2", Some(object));
    let mid_base = module.import_generic_instance(
        TypeDefOrRef::TypeDef(base.clone()),
        vec![TypeSig::sz_array(TypeSig::Var(0)), TypeSig::STRING],
    );
    let mid = class(&mut module, "Mid`1", Some(mid_base));
    let leaf_base =
        module.import_generic_instance(TypeDefOrRef::TypeDef(mid.clone()), vec![TypeSig::INT32]);
    let leaf = class(&mut module, "Leaf", Some(leaf_base));

    let bases: Vec<_> = leaf.base_types().collect();
    assert_eq!(
        bases,
        [
            (mid.clone(), vec![TypeSig::INT32]),
            (
                base.clone(),
                vec![TypeSig::sz_array(TypeSig::INT32), TypeSig::STRING]
            ),
        ]
    );
    // An open walk keeps the type's own parameters; an instance fills them in.
    assert_eq!(
        mid.base_types().collect::<Vec<_>>(),
        [(
            base.clone(),
            vec![TypeSig::sz_array(TypeSig::Var(0)), TypeSig::STRING]
        )]
    );
    assert_eq!(
        mid.base_types_of_instance(&[TypeSig::CHAR])
            .collect::<Vec<_>>(),
        [(
            base,
            vec![TypeSig::sz_array(TypeSig::CHAR), TypeSig::STRING]
        )]
    );
}

#[test]
fn member_ref_parent_type_args_are_those_of_a_generic_instance_parent() {
    let mut module = Module::new("Refs", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let list = module
        .corlib_type(("System.Collections.Generic", "List`1"))
        .unwrap();
    let void = MethodSig::new_instance(TypeSig::VOID, vec![]);

    let instance = module.import_generic_instance(list.clone(), vec![TypeSig::INT32]);
    let on_instance = module.import_method_on(&instance, "Clear", void.clone());
    let MemberToken::MemberRef(on_instance) = on_instance.unwrap() else {
        panic!("a member reference");
    };
    assert_eq!(on_instance.get().parent_type_args(), [TypeSig::INT32]);

    let MemberToken::MemberRef(on_open) = module.import_method_on(&list, "Clear", void).unwrap()
    else {
        panic!("a member reference");
    };
    assert!(on_open.get().parent_type_args().is_empty());

    // A type spec that isn't a generic instance has no arguments either.
    let array = Entry::new(TypeSpec {
        signature: TypeSig::sz_array(TypeSig::INT32),
        custom_attributes: Vec::new(),
    });
    on_open.get_mut().parent = MemberRefParent::TypeSpec(array);
    assert!(on_open.get().parent_type_args().is_empty());
}
