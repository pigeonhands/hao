//! Changing a member's or a type's declared accessibility.

use super::{Field, MemberAccessibility, Method, TypeDef};
use crate::dotnet::md::streams::tables_stream::{FieldFlags, MethodFlags, TypeAttributes};
use crate::error::{HaoError, Result};

impl MemberAccessibility {
    /// The value of a method's `MemberAccessMask` bits or a field's
    /// `FieldAccessMask` bits for this accessibility.
    pub(super) fn bits(self) -> u16 {
        match self {
            MemberAccessibility::CompilerControlled => 0,
            MemberAccessibility::Private => 1,
            MemberAccessibility::FamilyAndAssembly => 2,
            MemberAccessibility::Assembly => 3,
            MemberAccessibility::Family => 4,
            MemberAccessibility::FamilyOrAssembly => 5,
            MemberAccessibility::Public => 6,
        }
    }
}

impl Method {
    /// Sets the method's declared accessibility, leaving its other flags as
    /// they are.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let mut run = Method::public_static("Run", MethodSig::new_static(TypeSig::VOID, vec![]));
    /// run.set_accessibility(MemberAccessibility::Assembly);
    /// assert_eq!(run.accessibility(), MemberAccessibility::Assembly);
    /// assert_eq!(run.flags & MethodFlags::MemberAccessMask, MethodFlags::Assem);
    /// assert!(run.flags.contains(MethodFlags::Static));
    /// ```
    pub fn set_accessibility(&mut self, accessibility: MemberAccessibility) {
        let access = MethodFlags::from_bits_retain(accessibility.bits());
        self.flags = (self.flags - MethodFlags::MemberAccessMask) | access;
    }
}

impl Field {
    /// Sets the field's declared accessibility, leaving its other flags as
    /// they are.
    pub fn set_accessibility(&mut self, accessibility: MemberAccessibility) {
        let access = FieldFlags::from_bits_retain(accessibility.bits());
        self.flags = (self.flags - FieldFlags::FieldAccessMask) | access;
    }
}

impl TypeDef {
    /// Whether the type's visibility is one of the nested values: it has a
    /// declaring type, or its flags already hold a nested visibility (a type
    /// built to be nested, not added to its declaring type yet).
    fn has_nested_visibility(&self) -> bool {
        let visibility = (self.flags & TypeAttributes::VisibilityMask).bits();
        self.is_nested() || visibility > TypeAttributes::Public.bits()
    }

    /// The type's declared accessibility, in the terms used for members.
    ///
    /// A top-level type is [`Public`](MemberAccessibility::Public) or
    /// [`Assembly`](MemberAccessibility::Assembly) (`NotPublic`, C#
    /// `internal`). A nested type has any of the six nested visibilities.
    /// On a type with a declaring type, the two top-level values are read as
    /// the runtime treats them there: `Public` as public, `NotPublic` as
    /// private.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let outer = Entry::new(TypeDef::new(TypeAttributes::NotPublic, "Demo", "Outer", None));
    /// let inner = outer.add_nested_type(TypeDef::new(TypeAttributes::NestedFamily, "", "Inner", None));
    /// assert_eq!(outer.get().accessibility(), MemberAccessibility::Assembly);
    /// assert_eq!(inner.get().accessibility(), MemberAccessibility::Family);
    /// ```
    pub fn accessibility(&self) -> MemberAccessibility {
        let visibility = self.flags & TypeAttributes::VisibilityMask;
        if visibility == TypeAttributes::Public || visibility == TypeAttributes::NestedPublic {
            MemberAccessibility::Public
        } else if visibility == TypeAttributes::NestedPrivate {
            MemberAccessibility::Private
        } else if visibility == TypeAttributes::NestedFamily {
            MemberAccessibility::Family
        } else if visibility == TypeAttributes::NestedAssembly {
            MemberAccessibility::Assembly
        } else if visibility == TypeAttributes::NestedFamANDAssem {
            MemberAccessibility::FamilyAndAssembly
        } else if visibility == TypeAttributes::NestedFamORAssem {
            MemberAccessibility::FamilyOrAssembly
        } else if self.is_nested() {
            // `NotPublic` on a nested type.
            MemberAccessibility::Private
        } else {
            MemberAccessibility::Assembly
        }
    }

    /// Sets the type's declared accessibility, leaving its other flags as
    /// they are. The visibility value written depends on where the type is
    /// declared, since top-level and nested types use different ones:
    ///
    /// | accessibility | top-level | nested |
    /// |---|---|---|
    /// | `Public` | `Public` | `NestedPublic` |
    /// | `Assembly` | `NotPublic` | `NestedAssembly` |
    /// | `Private` | error | `NestedPrivate` |
    /// | `Family` | error | `NestedFamily` |
    /// | `FamilyAndAssembly` | error | `NestedFamANDAssem` |
    /// | `FamilyOrAssembly` | error | `NestedFamORAssem` |
    /// | `CompilerControlled` | error | error |
    ///
    /// A type counts as nested when it has a declaring type, or when its
    /// flags already hold a nested visibility (a type built to be nested and
    /// not added yet). Set the accessibility after nesting a type, or build
    /// it with a nested visibility, so the right value is chosen.
    ///
    /// Fails with [`HaoError::InvalidAccessibility`], changing nothing, for
    /// an accessibility the type can't have.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let outer = Entry::new(TypeDef::new(TypeAttributes::Public, "Demo", "Outer", None));
    /// let inner = outer.add_nested_type(TypeDef::new(TypeAttributes::NestedPublic, "", "Inner", None));
    ///
    /// outer.get_mut().set_accessibility(MemberAccessibility::Assembly).unwrap();
    /// inner.get_mut().set_accessibility(MemberAccessibility::Assembly).unwrap();
    /// assert_eq!(outer.get().flags & TypeAttributes::VisibilityMask, TypeAttributes::NotPublic);
    /// assert_eq!(inner.get().flags & TypeAttributes::VisibilityMask, TypeAttributes::NestedAssembly);
    ///
    /// // Only a nested type can be private.
    /// assert!(outer.get_mut().set_accessibility(MemberAccessibility::Private).is_err());
    /// assert!(inner.get_mut().set_accessibility(MemberAccessibility::Private).is_ok());
    /// ```
    pub fn set_accessibility(&mut self, accessibility: MemberAccessibility) -> Result<()> {
        let nested = self.has_nested_visibility();
        let visibility = match (accessibility, nested) {
            (MemberAccessibility::Public, false) => TypeAttributes::Public,
            (MemberAccessibility::Assembly, false) => TypeAttributes::NotPublic,
            (MemberAccessibility::Public, true) => TypeAttributes::NestedPublic,
            (MemberAccessibility::Private, true) => TypeAttributes::NestedPrivate,
            (MemberAccessibility::Family, true) => TypeAttributes::NestedFamily,
            (MemberAccessibility::Assembly, true) => TypeAttributes::NestedAssembly,
            (MemberAccessibility::FamilyAndAssembly, true) => TypeAttributes::NestedFamANDAssem,
            (MemberAccessibility::FamilyOrAssembly, true) => TypeAttributes::NestedFamORAssem,
            (
                MemberAccessibility::Private
                | MemberAccessibility::Family
                | MemberAccessibility::FamilyAndAssembly
                | MemberAccessibility::FamilyOrAssembly,
                false,
            ) => {
                return Err(HaoError::InvalidAccessibility(format!(
                    "the top-level type {} can only be Public or Assembly, not {accessibility:?}",
                    self.full_name()
                )))
            }
            (MemberAccessibility::CompilerControlled, _) => {
                return Err(HaoError::InvalidAccessibility(format!(
                    "the type {} can't be CompilerControlled: only methods and fields can",
                    self.full_name()
                )))
            }
        };
        self.flags = (self.flags - TypeAttributes::VisibilityMask) | visibility;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::Entry;
    use crate::dotnet::signature::{FieldSig, MethodSig, TypeSig};

    const ALL: [MemberAccessibility; 7] = [
        MemberAccessibility::CompilerControlled,
        MemberAccessibility::Private,
        MemberAccessibility::FamilyAndAssembly,
        MemberAccessibility::Assembly,
        MemberAccessibility::Family,
        MemberAccessibility::FamilyOrAssembly,
        MemberAccessibility::Public,
    ];

    #[test]
    fn a_method_takes_every_accessibility_and_keeps_its_other_flags() {
        let other = MethodFlags::Static | MethodFlags::HideBySig | MethodFlags::SpecialName;
        let mut method = Method::new(
            MethodFlags::Public | other,
            "Run",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        );
        for accessibility in ALL {
            method.set_accessibility(accessibility);
            assert_eq!(method.accessibility(), accessibility);
            assert_eq!(method.flags - MethodFlags::MemberAccessMask, other);
        }
        method.set_accessibility(MemberAccessibility::Family);
        assert_eq!(method.flags, MethodFlags::Family | other);
    }

    #[test]
    fn a_field_takes_every_accessibility_and_keeps_its_other_flags() {
        let other = FieldFlags::Static | FieldFlags::InitOnly;
        let mut field = Field::new(
            FieldFlags::Private | other,
            "Count",
            FieldSig { ty: TypeSig::INT32 },
        );
        for accessibility in ALL {
            field.set_accessibility(accessibility);
            assert_eq!(field.accessibility(), accessibility);
            assert_eq!(field.flags - FieldFlags::FieldAccessMask, other);
        }
        field.set_accessibility(MemberAccessibility::Public);
        assert_eq!(field.flags, FieldFlags::Public | other);
    }

    #[test]
    fn a_top_level_type_is_public_or_assembly() {
        let other = TypeAttributes::Sealed | TypeAttributes::BeforeFieldInit;
        let mut ty = TypeDef::new(TypeAttributes::Public | other, "Demo", "Api", None);
        assert_eq!(ty.accessibility(), MemberAccessibility::Public);

        ty.set_accessibility(MemberAccessibility::Assembly).unwrap();
        assert_eq!(ty.flags, TypeAttributes::NotPublic | other);
        assert_eq!(ty.accessibility(), MemberAccessibility::Assembly);
        ty.set_accessibility(MemberAccessibility::Public).unwrap();
        assert_eq!(ty.flags, TypeAttributes::Public | other);

        for refused in [
            MemberAccessibility::CompilerControlled,
            MemberAccessibility::Private,
            MemberAccessibility::Family,
            MemberAccessibility::FamilyAndAssembly,
            MemberAccessibility::FamilyOrAssembly,
        ] {
            let result = ty.set_accessibility(refused);
            assert!(
                matches!(result, Err(HaoError::InvalidAccessibility(_))),
                "{refused:?}"
            );
            // A refused change leaves the flags alone.
            assert_eq!(ty.flags, TypeAttributes::Public | other);
        }
    }

    #[test]
    fn a_nested_type_takes_the_nested_visibility_values() {
        let outer = Entry::new(TypeDef::new(TypeAttributes::Public, "Demo", "Outer", None));
        let other = TypeAttributes::Sealed;
        let inner = outer.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPublic | other,
            "",
            "Inner",
            None,
        ));
        let expected = [
            (MemberAccessibility::Public, TypeAttributes::NestedPublic),
            (MemberAccessibility::Private, TypeAttributes::NestedPrivate),
            (MemberAccessibility::Family, TypeAttributes::NestedFamily),
            (
                MemberAccessibility::Assembly,
                TypeAttributes::NestedAssembly,
            ),
            (
                MemberAccessibility::FamilyAndAssembly,
                TypeAttributes::NestedFamANDAssem,
            ),
            (
                MemberAccessibility::FamilyOrAssembly,
                TypeAttributes::NestedFamORAssem,
            ),
        ];
        for (accessibility, visibility) in expected {
            inner.get_mut().set_accessibility(accessibility).unwrap();
            assert_eq!(inner.get().flags, visibility | other);
            assert_eq!(inner.get().accessibility(), accessibility);
        }
        assert!(inner
            .get_mut()
            .set_accessibility(MemberAccessibility::CompilerControlled)
            .is_err());
        assert_eq!(inner.get().flags, TypeAttributes::NestedFamORAssem | other);
    }

    #[test]
    fn where_a_type_is_declared_decides_its_visibility_value() {
        // Built with a nested visibility, not added to a declaring type yet.
        let mut detached = TypeDef::new(TypeAttributes::NestedPrivate, "", "Inner", None);
        detached
            .set_accessibility(MemberAccessibility::Public)
            .unwrap();
        assert_eq!(detached.flags, TypeAttributes::NestedPublic);

        // Nested with a top-level visibility: the declaring type decides.
        let outer = Entry::new(TypeDef::new(TypeAttributes::Public, "Demo", "Outer", None));
        let inner = outer.add_nested_type(TypeDef::new(TypeAttributes::NotPublic, "", "I", None));
        assert_eq!(inner.get().accessibility(), MemberAccessibility::Private);
        inner
            .get_mut()
            .set_accessibility(MemberAccessibility::Assembly)
            .unwrap();
        assert_eq!(inner.get().flags, TypeAttributes::NestedAssembly);
    }
}
