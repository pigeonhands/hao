//! Reading a member token's signature and name in place, without cloning
//! them out of the entry: for code that only inspects them, such as stack
//! accounting on every call or matching a callee by name.

use super::MemberToken;
use crate::dotnet::entries::MethodDefOrRef;
use crate::dotnet::signature::{MemberRefSig, MethodSig};

impl MemberToken {
    /// Runs `f` on the signature of a method operand, borrowed from its entry,
    /// and returns what `f` returns; `None` (without calling `f`) for a field
    /// or type token. A `MethodSpec` gives the signature of the generic method
    /// it instantiates.
    ///
    /// Use it instead of [`method_sig`](Self::method_sig), which clones, when
    /// only reading the signature. `f` must not mutably borrow the entry the
    /// signature lives in.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let method = Entry::new(Method::public_static(
    ///     "Add",
    ///     MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
    /// ));
    /// let token = MemberToken::Method(method);
    /// assert_eq!(token.with_method_sig(|sig| sig.params.len()), Some(2));
    /// assert!(token.name_is("Add") && !token.name_is("Sub"));
    /// ```
    pub fn with_method_sig<R>(&self, f: impl FnOnce(&MethodSig) -> R) -> Option<R> {
        fn of_reference<R>(
            reference: &crate::dotnet::entries::Entry<crate::dotnet::entries::MemberRef>,
            f: impl FnOnce(&MethodSig) -> R,
        ) -> Option<R> {
            match &reference.get().signature {
                MemberRefSig::Method(sig) => Some(f(sig)),
                MemberRefSig::Field(_) => None,
            }
        }
        match self {
            Self::Method(method) => Some(f(&method.get().signature)),
            Self::MemberRef(reference) => of_reference(reference, f),
            Self::MethodSpec(spec) => match &spec.get().method {
                MethodDefOrRef::Method(method) => Some(f(&method.get().signature)),
                MethodDefOrRef::MemberRef(reference) => of_reference(reference, f),
            },
            Self::TypeDef(_) | Self::TypeRef(_) | Self::TypeSpec(_) | Self::Field(_) => None,
        }
    }

    /// Whether the member's simple name (see [`name`](Self::name)) is `name`,
    /// compared in place rather than cloned. A `TypeSpec` has no name, so
    /// matches only `""`.
    pub fn name_is(&self, name: &str) -> bool {
        match self {
            Self::Method(method) => method.get().name == name,
            Self::MemberRef(reference) => reference.get().name == name,
            Self::MethodSpec(spec) => match &spec.get().method {
                MethodDefOrRef::Method(method) => method.get().name == name,
                MethodDefOrRef::MemberRef(reference) => reference.get().name == name,
            },
            Self::Field(field) => field.get().name == name,
            Self::TypeDef(ty) => ty.get().name == name,
            Self::TypeRef(ty) => ty.get().name == name,
            Self::TypeSpec(_) => name.is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::dotnet::entries::{MemberRef, MemberRefParent, MethodSpec};
    use crate::dotnet::signature::{FieldSig, MemberRefSig};
    use crate::prelude::*;

    #[test]
    fn borrowed_accessors_agree_with_the_cloning_ones() {
        let method = Entry::new(Method::public_static(
            "Pick",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::INT32]),
        ));
        let reference = Entry::new(MemberRef {
            parent: MemberRefParent::default(),
            name: "Pick".into(),
            signature: MemberRefSig::Method(MethodSig::new_instance(TypeSig::VOID, vec![])),
            custom_attributes: Vec::new(),
        });
        let field_reference = Entry::new(MemberRef {
            parent: MemberRefParent::default(),
            name: "Value".into(),
            signature: MemberRefSig::Field(FieldSig::new(TypeSig::INT32)),
            custom_attributes: Vec::new(),
        });
        let spec = Entry::new(MethodSpec {
            method: crate::dotnet::entries::MethodDefOrRef::Method(method.clone()),
            instantiation: vec![TypeSig::INT32],
            custom_attributes: Vec::new(),
        });
        for token in [
            MemberToken::Method(method),
            MemberToken::MemberRef(reference),
            MemberToken::MemberRef(field_reference),
            MemberToken::MethodSpec(spec),
        ] {
            assert_eq!(token.with_method_sig(Clone::clone), token.method_sig());
            assert!(token.name_is(&token.name()));
            assert!(!token.name_is("Other"));
        }
    }
}
