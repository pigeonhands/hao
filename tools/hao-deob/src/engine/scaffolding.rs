//! Recognising the shape of the helper types a protector injects.
//!
//! A protector keeps its constant pools, decrypters and call proxies in types
//! of its own. Their names are whatever the protector chose, so they are
//! recognised by shape: a *static holder*, a top-level class that can't be
//! instantiated or derived from and has nothing but static members. Nothing
//! outside the module's own code has a reason to touch one, which is what
//! lets a protector's deobfuscator treat its statics as private to the module
//! whatever their declared visibility.

use hao::dotnet::entries::TypeDef;
use hao::dotnet::md::streams::tables_stream::TypeAttributes;

/// Whether `ty` is a static holder: a top-level `abstract sealed` class (what
/// a C# `static class` compiles to) that implements nothing, declares no
/// generic parameters, properties or events, and whose fields and methods are
/// all static.
pub fn is_static_holder(ty: &TypeDef) -> bool {
    ty.declaring_type.upgrade().is_none()
        && ty.flags.contains(TypeAttributes::Abstract)
        && ty.flags.contains(TypeAttributes::Sealed)
        && !ty.flags.contains(TypeAttributes::Interface)
        && ty.interfaces.is_empty()
        && ty.generic_params.is_empty()
        && ty.properties.is_empty()
        && ty.events.is_empty()
        && ty.fields.iter().all(|field| field.get().is_static())
        && ty.methods.iter().all(|method| method.get().is_static())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::*;

    fn module() -> Module {
        Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    #[test]
    fn a_static_class_with_static_members_is_a_holder() {
        let mut module = module();
        let holder = module.add_static_class("T", "Holder").unwrap();
        holder.add_field(Field::public_static(
            "pool",
            FieldSig { ty: TypeSig::INT32 },
        ));
        holder.add_method(Method::new_cctor());
        assert!(is_static_holder(&holder.get()));
    }

    #[test]
    fn an_instantiable_class_is_not_a_holder() {
        let mut module = module();
        let class = module.add_type(TypeDef::new(TypeAttributes::Public, "T", "C", None));
        assert!(!is_static_holder(&class.get()));
        class.get_mut().flags |= TypeAttributes::Abstract | TypeAttributes::Sealed;
        assert!(is_static_holder(&class.get()));
        class.add_method(Method::new_ctor(vec![]));
        assert!(!is_static_holder(&class.get()), "it has an instance method");
    }

    #[test]
    fn a_nested_or_instance_carrying_type_is_not_a_holder() {
        let mut module = module();
        let outer = module.add_static_class("T", "Outer").unwrap();
        let nested = outer.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPublic | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "Inner",
            None,
        ));
        assert!(!is_static_holder(&nested.get()));
        outer.add_field(Field::new(
            FieldFlags::Public,
            "instance",
            FieldSig { ty: TypeSig::INT32 },
        ));
        assert!(!is_static_holder(&outer.get()));
    }
}
