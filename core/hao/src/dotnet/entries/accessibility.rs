//! Member accessibility: what a member's access flags let other code do, as
//! the runtime checks it.
//!
//! [`Method::accessibility`], [`Field::accessibility`] and
//! [`TypeDef::accessibility`] read the declared accessibility as one
//! [`MemberAccessibility`], and each type's `set_accessibility` changes it.
//! Properties and events have no accessibility of their own in metadata:
//! theirs is that of their accessor methods.
//!
//! Two questions are answered here. Whether another assembly can reach a
//! member ([`Method::is_externally_visible`], [`Field::is_externally_visible`]),
//! which decides whether a member is part of the assembly's contract. And
//! whether code in one type of the assembly may reference a member of another
//! ([`MemberToken::is_accessible_from`]), which decides whether a reference
//! can be moved from one method into another: a `private` method called from
//! another type throws `MethodAccessException`.

use super::{Entry, Field, Method, MethodDefOrRef, TypeDef, TypeDefOrRef};
use crate::dotnet::il::MemberToken;
use crate::dotnet::md::streams::tables_stream::{FieldFlags, MethodFlags, TypeAttributes};
use crate::dotnet::signature::MemberRefSig;

/// The declared accessibility of a method or field: the value of a method's
/// `MemberAccessMask` bits or a field's `FieldAccessMask` bits, which share
/// one encoding. A type's visibility is read and set in the same terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
pub enum MemberAccessibility {
    /// Not referenceable by name; reached only through its definition token.
    CompilerControlled,
    /// `private`: the declaring type and the types nested in it.
    Private,
    /// `private protected`: derived types of this assembly.
    FamilyAndAssembly,
    /// `internal`: this assembly.
    Assembly,
    /// `protected`: derived types.
    Family,
    /// `protected internal`: derived types, and this assembly.
    FamilyOrAssembly,
    /// `public`.
    Public,
}

impl MemberAccessibility {
    fn from_bits(bits: u16) -> Self {
        match bits & 0x7 {
            0 => MemberAccessibility::CompilerControlled,
            1 => MemberAccessibility::Private,
            2 => MemberAccessibility::FamilyAndAssembly,
            3 => MemberAccessibility::Assembly,
            4 => MemberAccessibility::Family,
            5 => MemberAccessibility::FamilyOrAssembly,
            _ => MemberAccessibility::Public,
        }
    }

    /// Whether another assembly can reach a member with this accessibility,
    /// on a type it can see: `public`, `protected` and `protected internal`.
    pub fn reaches_other_assemblies(self) -> bool {
        match self {
            MemberAccessibility::Public
            | MemberAccessibility::Family
            | MemberAccessibility::FamilyOrAssembly => true,
            MemberAccessibility::CompilerControlled
            | MemberAccessibility::Private
            | MemberAccessibility::FamilyAndAssembly
            | MemberAccessibility::Assembly => false,
        }
    }
}

impl Method {
    /// The method's declared accessibility.
    pub fn accessibility(&self) -> MemberAccessibility {
        MemberAccessibility::from_bits((self.flags & MethodFlags::MemberAccessMask).bits())
    }

    /// Whether another assembly can reach the method: its accessibility
    /// [reaches other assemblies](MemberAccessibility::reaches_other_assemblies)
    /// and its declaring type [is visible](TypeDef::is_visible) to them. A
    /// method not yet added to a type is judged on its accessibility alone.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let void = || MethodSig::new_static(TypeSig::VOID, vec![]);
    /// let public = Entry::new(TypeDef::new(TypeAttributes::Public, "Demo", "Api", None));
    /// let internal = Entry::new(TypeDef::new(TypeAttributes::NotPublic, "Demo", "Impl", None));
    ///
    /// assert!(public.add_method(Method::public_static("Run", void())).get().is_externally_visible());
    /// assert!(!internal.add_method(Method::public_static("Run", void())).get().is_externally_visible());
    /// let helper = Method::new(MethodFlags::Assem | MethodFlags::Static, "Helper", void());
    /// assert!(!public.add_method(helper).get().is_externally_visible());
    /// ```
    pub fn is_externally_visible(&self) -> bool {
        self.accessibility().reaches_other_assemblies()
            && self
                .declaring_type
                .upgrade()
                .is_none_or(|owner| owner.get().is_visible())
    }
}

impl Field {
    /// The field's declared accessibility.
    pub fn accessibility(&self) -> MemberAccessibility {
        MemberAccessibility::from_bits((self.flags & FieldFlags::FieldAccessMask).bits())
    }

    /// Whether another assembly can reach the field: its accessibility
    /// [reaches other assemblies](MemberAccessibility::reaches_other_assemblies)
    /// and its declaring type [is visible](TypeDef::is_visible) to them. A
    /// field not yet added to a type is judged on its accessibility alone.
    pub fn is_externally_visible(&self) -> bool {
        self.accessibility().reaches_other_assemblies()
            && self
                .declaring_type
                .upgrade()
                .is_none_or(|owner| owner.get().is_visible())
    }
}

impl Entry<TypeDef> {
    /// Whether this type is `enclosing_type` or nested in it, at any depth.
    pub fn is_same_or_nested_in(&self, enclosing_type: &Entry<TypeDef>) -> bool {
        let mut current = Some(self.clone());
        while let Some(ty) = current {
            if ty == *enclosing_type {
                return true;
            }
            current = ty.get().declaring_type.upgrade();
        }
        false
    }

    /// Whether this type, or a type it is nested in, derives from `base_type`
    /// (through [`base_types`](Self::base_types), so through loaded
    /// definitions only): what lets its code use `base_type`'s `protected`
    /// members.
    pub fn is_family_of(&self, base_type: &Entry<TypeDef>) -> bool {
        let mut enclosing = Some(self.clone());
        while let Some(candidate) = enclosing {
            if candidate.base_types().any(|(base, _)| base == *base_type) {
                return true;
            }
            enclosing = candidate.get().declaring_type.upgrade();
        }
        false
    }

    /// Whether code in `referencing_type`, a type of the same assembly, may
    /// name this type: always for a top-level type; for a nested one, when its
    /// enclosing type may be named and its nested visibility lets
    /// `referencing_type` in.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let outer = Entry::new(TypeDef::new(TypeAttributes::Public, "Demo", "Outer", None));
    /// let other = Entry::new(TypeDef::new(TypeAttributes::Public, "Demo", "Other", None));
    /// let hidden = outer.add_nested_type(TypeDef::new(TypeAttributes::NestedPrivate, "", "Hidden", None));
    ///
    /// assert!(hidden.is_accessible_from(&outer));
    /// assert!(!hidden.is_accessible_from(&other));
    /// assert!(outer.is_accessible_from(&other));
    /// ```
    pub fn is_accessible_from(&self, referencing_type: &Entry<TypeDef>) -> bool {
        let ty = self.get();
        let Some(outer) = ty.declaring_type.upgrade() else {
            return true;
        };
        if !outer.is_accessible_from(referencing_type) {
            return false;
        }
        let visibility = ty.flags & TypeAttributes::VisibilityMask;
        if visibility == TypeAttributes::NestedPublic
            || visibility == TypeAttributes::NestedAssembly
            || visibility == TypeAttributes::NestedFamORAssem
        {
            true
        } else if visibility == TypeAttributes::NestedFamily
            || visibility == TypeAttributes::NestedFamANDAssem
        {
            referencing_type.is_same_or_nested_in(&outer) || referencing_type.is_family_of(&outer)
        } else {
            // NestedPrivate, and a top-level visibility on a nested type.
            referencing_type.is_same_or_nested_in(&outer)
        }
    }

    /// Whether code in `referencing_type` may reference a member of this type
    /// declared with `accessibility` (both types in the same assembly).
    fn admits_member_reference(
        &self,
        accessibility: MemberAccessibility,
        referencing_type: &Entry<TypeDef>,
    ) -> bool {
        if !self.is_accessible_from(referencing_type) {
            return false;
        }
        match accessibility {
            MemberAccessibility::Public
            | MemberAccessibility::Assembly
            | MemberAccessibility::FamilyOrAssembly => true,
            MemberAccessibility::Private | MemberAccessibility::CompilerControlled => {
                referencing_type.is_same_or_nested_in(self)
            }
            MemberAccessibility::Family | MemberAccessibility::FamilyAndAssembly => {
                referencing_type.is_same_or_nested_in(self) || referencing_type.is_family_of(self)
            }
        }
    }
}

impl Entry<Method> {
    /// Whether code in `referencing_type`, a type of the same assembly, may
    /// call or otherwise reference this method. `false` for a method that
    /// isn't part of a type.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let void = || MethodSig::new_static(TypeSig::VOID, vec![]);
    /// let owner = Entry::new(TypeDef::new(TypeAttributes::Public, "Demo", "Owner", None));
    /// let other = Entry::new(TypeDef::new(TypeAttributes::Public, "Demo", "Other", None));
    /// let secret = owner.add_method(Method::new(
    ///     MethodFlags::Private | MethodFlags::Static,
    ///     "Secret",
    ///     void(),
    /// ));
    /// let shared = owner.add_method(Method::new(
    ///     MethodFlags::Assem | MethodFlags::Static,
    ///     "Shared",
    ///     void(),
    /// ));
    ///
    /// assert!(secret.is_accessible_from(&owner) && !secret.is_accessible_from(&other));
    /// assert!(shared.is_accessible_from(&other));
    /// ```
    pub fn is_accessible_from(&self, referencing_type: &Entry<TypeDef>) -> bool {
        let method = self.get();
        method.declaring_type.upgrade().is_some_and(|owner| {
            owner.admits_member_reference(method.accessibility(), referencing_type)
        })
    }
}

impl Entry<Field> {
    /// Whether code in `referencing_type`, a type of the same assembly, may
    /// read, write or otherwise reference this field. `false` for a field
    /// that isn't part of a type.
    pub fn is_accessible_from(&self, referencing_type: &Entry<TypeDef>) -> bool {
        let field = self.get();
        field.declaring_type.upgrade().is_some_and(|owner| {
            owner.admits_member_reference(field.accessibility(), referencing_type)
        })
    }
}

impl MemberToken {
    /// Whether code in `referencing_type` may reference the method or field
    /// this token names.
    ///
    /// A member defined in the module is checked against its accessibility
    /// and its declaring type's nesting. A member of another assembly (a
    /// `MemberRef` on a type reference) is taken as accessible: only its
    /// public surface can be referenced from outside it, apart from
    /// `protected` members of a base type. A `MemberRef` on a type of this
    /// module is accessible only if every member of that type with its name
    /// is. A type token is never accessible: it names no member.
    pub fn is_accessible_from(&self, referencing_type: &Entry<TypeDef>) -> bool {
        match self {
            MemberToken::Method(method) => method.is_accessible_from(referencing_type),
            MemberToken::Field(field) => field.is_accessible_from(referencing_type),
            MemberToken::MethodSpec(spec) => {
                let method = spec.get().method.clone();
                match method {
                    MethodDefOrRef::Method(method) => method.is_accessible_from(referencing_type),
                    MethodDefOrRef::MemberRef(reference) => {
                        MemberToken::MemberRef(reference).is_accessible_from(referencing_type)
                    }
                }
            }
            MemberToken::MemberRef(reference) => {
                let reference = reference.get();
                let Some(owner) = reference
                    .parent
                    .as_type()
                    .and_then(|parent| defining_type(&parent))
                else {
                    return true;
                };
                let owner = owner.get();
                match &reference.signature {
                    MemberRefSig::Method(_) => owner
                        .methods
                        .iter()
                        .filter(|method| method.get().name == reference.name)
                        .all(|method| method.is_accessible_from(referencing_type)),
                    MemberRefSig::Field(_) => owner
                        .fields
                        .iter()
                        .filter(|field| field.get().name == reference.name)
                        .all(|field| field.is_accessible_from(referencing_type)),
                }
            }
            MemberToken::TypeDef(_) | MemberToken::TypeRef(_) | MemberToken::TypeSpec(_) => false,
        }
    }
}

/// The type definition `ty` names directly or as the generic type of an
/// instantiation; `None` for a reference to another assembly's type.
fn defining_type(ty: &TypeDefOrRef) -> Option<Entry<TypeDef>> {
    match ty {
        TypeDefOrRef::TypeDef(definition) => Some(definition.clone()),
        TypeDefOrRef::TypeSpec(spec) => defining_type(spec.get().signature.type_def_or_ref()?),
        TypeDefOrRef::TypeRef(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::signature::{FieldSig, MethodSig, TypeSig};

    fn class(flags: TypeAttributes, name: &str, base: Option<&Entry<TypeDef>>) -> Entry<TypeDef> {
        Entry::new(TypeDef::new(
            flags,
            "Demo",
            name,
            base.map(|base| TypeDefOrRef::TypeDef(base.clone())),
        ))
    }

    fn method(owner: &Entry<TypeDef>, access: MethodFlags) -> Entry<Method> {
        owner.add_method(Method::new(
            access | MethodFlags::Static,
            "M",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        ))
    }

    #[test]
    fn accessibility_reads_the_access_bits() {
        let owner = class(TypeAttributes::Public, "Owner", None);
        for (flags, expected) in [
            (MethodFlags::Private, MemberAccessibility::Private),
            (
                MethodFlags::FamANDAssem,
                MemberAccessibility::FamilyAndAssembly,
            ),
            (MethodFlags::Assem, MemberAccessibility::Assembly),
            (MethodFlags::Family, MemberAccessibility::Family),
            (
                MethodFlags::FamORAssem,
                MemberAccessibility::FamilyOrAssembly,
            ),
            (MethodFlags::Public, MemberAccessibility::Public),
        ] {
            assert_eq!(method(&owner, flags).get().accessibility(), expected);
        }
        let field = owner.add_field(Field::new(
            FieldFlags::Family | FieldFlags::Static,
            "f",
            FieldSig { ty: TypeSig::INT32 },
        ));
        assert_eq!(field.get().accessibility(), MemberAccessibility::Family);
        assert!(field.get().is_externally_visible());
    }

    #[test]
    fn a_protected_member_is_reachable_from_a_derived_type_and_what_it_nests() {
        let base = class(TypeAttributes::Public, "Base", None);
        let derived = class(TypeAttributes::Public, "Derived", Some(&base));
        let unrelated = class(TypeAttributes::Public, "Unrelated", None);
        let nested_in_derived = derived.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPrivate,
            "",
            "Inner",
            None,
        ));
        let protected = method(&base, MethodFlags::Family);

        assert!(protected.is_accessible_from(&base));
        assert!(protected.is_accessible_from(&derived));
        assert!(protected.is_accessible_from(&nested_in_derived));
        assert!(!protected.is_accessible_from(&unrelated));
        assert!(protected.get().is_externally_visible());
    }

    #[test]
    fn a_private_member_is_reachable_from_nested_types_only() {
        let owner = class(TypeAttributes::Public, "Owner", None);
        let nested = owner.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPublic,
            "",
            "Inner",
            None,
        ));
        let derived = class(TypeAttributes::Public, "Derived", Some(&owner));
        let private = method(&owner, MethodFlags::Private);

        assert!(private.is_accessible_from(&nested));
        assert!(!private.is_accessible_from(&derived));
        assert!(!private.get().is_externally_visible());
    }

    #[test]
    fn a_member_of_a_hidden_nested_type_is_hidden_with_it() {
        let outer = class(TypeAttributes::Public, "Outer", None);
        let other = class(TypeAttributes::Public, "Other", None);
        let hidden = outer.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPrivate,
            "",
            "Hidden",
            None,
        ));
        let public = method(&hidden, MethodFlags::Public);

        assert!(public.is_accessible_from(&outer));
        assert!(!public.is_accessible_from(&other));
        assert!(!public.get().is_externally_visible());
        assert!(MemberToken::Method(public).is_accessible_from(&outer));
    }

    #[test]
    fn a_type_token_names_no_member() {
        let owner = class(TypeAttributes::Public, "Owner", None);
        assert!(!MemberToken::TypeDef(owner.clone()).is_accessible_from(&owner));
    }
}
