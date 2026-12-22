//! Coded indexes (ECMA-335 §II.24.2.6): a row index plus a small tag saying
//! which table it points into, packed into one 2- or 4-byte column.
//!
//! Each kind of coded index is an enum implementing [`CodedTokenTarget`]
//! whose variants are the tables it can point into, in tag order. A column
//! of that kind is read as a [`CodedToken`] of the enum.

use std::fmt::Debug;

use strum::{FromRepr, IntoStaticStr};

use crate::{
    dotnet::md::streams::tables_stream::metadata::TableRowCount,
    error::{HaoError, Result},
    io::ReadData,
};

use super::{TableRows, TablesStreamReader, ValueSize};

/// A decoded coded index: which table (`target`) and which row (`rid`).
#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
pub struct CodedToken<T: CodedTokenTarget> {
    /// 1-based row in the target table; 0 means null.
    pub rid: u32,
    /// The table the row is in.
    pub target: T,
}

impl<T: CodedTokenTarget> CodedToken<T> {
    /// Points at row `rid` of `target`.
    pub fn new(target: T, rid: u32) -> Self {
        Self { rid, target }
    }

    /// Packs into the stored form: `rid` shifted left by the tag width, with the
    /// tag in the low bits.
    pub fn encode(&self) -> u32 {
        (self.rid << T::BITS) | self.target.tag()
    }

    /// Unpacks a stored value. Errors if the tag isn't one of `T`'s tables.
    pub fn decode(coded_value: u32) -> Result<Self> {
        let offset_mask = 0xFFFFFFFF << T::BITS;
        let target_mask = !offset_mask;

        let table_offset = coded_value >> T::BITS;
        let target = coded_value & target_mask;

        Ok(CodedToken {
            rid: table_offset,
            target: T::from_tag(target).ok_or_else(|| {
                HaoError::InvalidCodedToken(coded_value, std::any::type_name::<T>())
            })?,
        })
    }
}

impl<'a, T: CodedTokenTarget> ReadData<CodedToken<T>> for TablesStreamReader<'a> {
    fn read(&mut self) -> Result<CodedToken<T>> {
        let coded_value = match T::token_size(&self.header.coded_token_sizes) {
            ValueSize::Big => self.read()?,
            ValueSize::Small => {
                let small: u16 = self.read()?;
                small as u32
            }
        };

        CodedToken::decode(coded_value)
    }
}

/// Whether each kind of coded index is 2 or 4 bytes in this tables stream. A
/// kind is 4 bytes once a table it can point into has too many rows to fit in
/// the 16 bits left after the tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CodedTokenSizes {
    /// Width of [`TypeDefOrRefToken`] columns.
    pub type_def_or_ref: ValueSize,
    /// Width of [`HasConstantToken`] columns.
    pub has_constant: ValueSize,
    /// Width of [`HasCustomAttributeToken`] columns.
    pub has_custom_attribute: ValueSize,
    /// Width of [`HasFieldMarshalToken`] columns.
    pub has_field_marshal: ValueSize,
    /// Width of [`HasDeclSecurityToken`] columns.
    pub has_decl_security: ValueSize,
    /// Width of [`MemberRefParentToken`] columns.
    pub member_ref_parent: ValueSize,
    /// Width of [`HasSemanticToken`] columns.
    pub has_semantic: ValueSize,
    /// Width of [`MethodDefOrRefToken`] columns.
    pub method_def_or_ref: ValueSize,
    /// Width of [`MemberForwardedToken`] columns.
    pub member_forwarded: ValueSize,
    /// Width of [`ImplementationToken`] columns.
    pub implementation: ValueSize,
    /// Width of [`CustomAttributeTypeToken`] columns.
    pub custom_attribute_type: ValueSize,
    /// Width of [`ResolutionScopeToken`] columns.
    pub resolution_scope: ValueSize,
    /// Width of [`TypeOrMethodDefToken`] columns.
    pub type_or_method_def: ValueSize,
    /// Width of [`HasCustomDebugInformationToken`] columns.
    pub has_custom_debug_information: ValueSize,
}

impl CodedTokenSizes {
    /// Works out every width from the tables' row counts.
    pub fn from_header(rows: &TableRows) -> Self {
        fn size_from_rows(bits: usize, rows: &[TableRowCount]) -> ValueSize {
            let max_row = rows.iter().map(|i| i.0).max().unwrap_or(0);
            // A column is Big once `max_row << bits` no longer fits in 16 bits.
            // Compared the other way around (`max_row > 0xFFFF >> bits`) so a
            // huge, attacker-controlled `max_row` can't overflow the shift and
            // wrap to a value that mis-sizes the column as Small.
            if max_row > (u16::MAX as u32 >> bits) {
                ValueSize::Big
            } else {
                ValueSize::Small
            }
        }

        Self {
            type_def_or_ref: size_from_rows(
                TypeDefOrRefToken::BITS,
                &[rows.type_def, rows.type_ref, rows.type_spec],
            ),

            has_constant: size_from_rows(
                HasConstantToken::BITS,
                &[rows.field, rows.param, rows.property],
            ),

            has_custom_attribute: size_from_rows(
                HasCustomAttributeToken::BITS,
                &[
                    rows.method,
                    rows.field,
                    rows.type_ref,
                    rows.type_def,
                    rows.param,
                    rows.interface_impl,
                    rows.member_ref,
                    rows.module,
                    rows.decl_security,
                    rows.property,
                    rows.event,
                    rows.stand_alone_sig,
                    rows.module_ref,
                    rows.type_spec,
                    rows.assembly,
                    rows.assembly_ref,
                    rows.file,
                    rows.exported_type,
                    rows.manifest_resource,
                    rows.generic_param,
                    rows.generic_param_constraint,
                    rows.method_spec,
                    rows.module,
                    rows.module,
                ],
            ),

            has_field_marshal: size_from_rows(
                HasFieldMarshalToken::BITS,
                &[rows.field, rows.param],
            ),

            has_decl_security: size_from_rows(
                HasDeclSecurityToken::BITS,
                &[rows.type_def, rows.method, rows.assembly],
            ),

            member_ref_parent: size_from_rows(
                MemberRefParentToken::BITS,
                &[
                    rows.type_def,
                    rows.type_ref,
                    rows.module_ref,
                    rows.method,
                    rows.type_spec,
                ],
            ),

            has_semantic: size_from_rows(HasSemanticToken::BITS, &[rows.event, rows.property]),

            method_def_or_ref: size_from_rows(
                MethodDefOrRefToken::BITS,
                &[rows.method, rows.member_ref],
            ),

            member_forwarded: size_from_rows(
                MemberForwardedToken::BITS,
                &[rows.field, rows.method],
            ),

            implementation: size_from_rows(
                ImplementationToken::BITS,
                &[rows.file, rows.assembly_ref, rows.exported_type],
            ),

            custom_attribute_type: size_from_rows(
                CustomAttributeTypeToken::BITS,
                &[
                    rows.module,
                    rows.module,
                    rows.method,
                    rows.member_ref,
                    rows.module,
                ],
            ),

            resolution_scope: size_from_rows(
                ResolutionScopeToken::BITS,
                &[
                    rows.module,
                    rows.module_ref,
                    rows.assembly_ref,
                    rows.type_ref,
                ],
            ),

            type_or_method_def: size_from_rows(
                TypeOrMethodDefToken::BITS,
                &[rows.type_def, rows.method],
            ),

            has_custom_debug_information: size_from_rows(
                HasCustomDebugInformationToken::BITS,
                &[
                    rows.method,
                    rows.field,
                    rows.type_ref,
                    rows.type_def,
                    rows.param,
                    rows.interface_impl,
                    rows.member_ref,
                    rows.module,
                    rows.decl_security,
                    rows.property,
                    rows.event,
                    rows.stand_alone_sig,
                    rows.module_ref,
                    rows.type_spec,
                    rows.assembly,
                    rows.assembly_ref,
                    rows.file,
                    rows.exported_type,
                    rows.manifest_resource,
                    rows.generic_param,
                    rows.generic_param_constraint,
                    rows.method_spec,
                    rows.document,
                    rows.local_scope,
                    rows.local_variable,
                    rows.local_constant,
                    rows.import_scope,
                ],
            ),
        }
    }
}

/// A kind of coded index: the set of tables it can point into, as an enum
/// whose discriminants are the tags.
pub trait CodedTokenTarget: Sized + Copy {
    /// Number of low bits that hold the tag.
    const BITS: usize;
    /// Width of this kind of column, looked up in `sizes`.
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize;
    /// The table for `tag`, or `None` if the tag is out of range.
    fn from_tag(tag: u32) -> Option<Self>;
    /// The tag of this table.
    fn tag(self) -> u32;
}

/// A coded index to a type: defined here, referenced, or constructed. Used for
/// base types, interfaces, constraints and event types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum TypeDefOrRefToken {
    /// A type defined in this module.
    TypeDef,
    /// A type from another module or assembly.
    TypeRef,
    /// A constructed type (generic instance, array, pointer).
    TypeSpec,
}
impl CodedTokenTarget for TypeDefOrRefToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 2;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.type_def_or_ref
    }
}

/// A coded index to what a Constant row is the default value of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum HasConstantToken {
    /// A field: a `const` or a field with a default.
    Field,
    /// A parameter with a default value.
    Param,
    /// A property with a default value.
    Property,
}
impl CodedTokenTarget for HasConstantToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 2;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.has_constant
    }
}

/// A coded index to what a custom attribute is applied to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr, IntoStaticStr)]
#[repr(u32)]
pub enum HasCustomAttributeToken {
    /// A method.
    Method,
    /// A field.
    Field,
    /// A type from another module or assembly.
    TypeRef,
    /// A type defined in this module.
    TypeDef,
    /// A parameter or return value.
    Param,
    /// A type's implementation of an interface.
    InterfaceImpl,
    /// A referenced method or field.
    MemberRef,
    /// This module.
    Module,
    /// A security declaration.
    DeclSecurity,
    /// A property.
    Property,
    /// An event.
    Event,
    /// A standalone signature.
    StandAloneSig,
    /// A referenced module.
    ModuleRef,
    /// A constructed type.
    TypeSpec,
    /// This assembly.
    Assembly,
    /// A referenced assembly.
    AssemblyRef,
    /// A file of this assembly.
    File,
    /// An exported type.
    ExportedType,
    /// A resource.
    ManifestResource,
    /// A generic parameter.
    GenericParam,
    /// A generic parameter constraint.
    GenericParamConstraint,
    /// A generic method instance.
    MethodSpec,
}
impl CodedTokenTarget for HasCustomAttributeToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 5;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.has_custom_attribute
    }
}

/// A coded index to what a FieldMarshal row describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum HasFieldMarshalToken {
    /// A field.
    Field,
    /// A parameter or return value.
    Param,
}
impl CodedTokenTarget for HasFieldMarshalToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 1;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.has_field_marshal
    }
}

/// A coded index to what a DeclSecurity row applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum HasDeclSecurityToken {
    /// A type defined in this module.
    TypeDef,
    /// A method.
    Method,
    /// This assembly.
    Assembly,
}
impl CodedTokenTarget for HasDeclSecurityToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 2;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.has_decl_security
    }
}

/// A coded index to where a MemberRef's member is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum MemberRefParentToken {
    /// A type defined in this module.
    TypeDef,
    /// A type from another module or assembly.
    TypeRef,
    /// Another module, for its global members.
    ModuleRef,
    /// A vararg method defined here, for a call site that passes extra
    /// arguments.
    Method,
    /// A constructed type, such as a generic instance.
    TypeSpec,
}
impl CodedTokenTarget for MemberRefParentToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 3;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.member_ref_parent
    }
}

/// A coded index to the event or property of a MethodSemantics row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum HasSemanticToken {
    /// An event.
    Event,
    /// A property.
    Property,
}
impl CodedTokenTarget for HasSemanticToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 1;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.has_semantic
    }
}

/// A coded index to a method: defined here or referenced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum MethodDefOrRefToken {
    /// A method defined in this module.
    Method,
    /// A referenced method.
    MemberRef,
}
impl CodedTokenTarget for MethodDefOrRefToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 1;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.method_def_or_ref
    }
}

/// A coded index to the member an ImplMap (P/Invoke) row describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum MemberForwardedToken {
    /// A field. The encoding allows it, but only methods are P/Invoke.
    Field,
    /// A method.
    Method,
}
impl CodedTokenTarget for MemberForwardedToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 1;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.member_forwarded
    }
}

/// A coded index to where an exported type or resource actually is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum ImplementationToken {
    /// Another file of this assembly.
    File,
    /// Another assembly.
    AssemblyRef,
    /// The enclosing exported type, for a nested exported type.
    ExportedType,
}
impl CodedTokenTarget for ImplementationToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 2;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.implementation
    }
}

/// A coded index to the constructor a custom attribute calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum CustomAttributeTypeToken {
    /// A constructor defined in this module. Tags 0 and 1 are unused.
    Method = 2,
    /// A referenced constructor. Tag 4 is unused.
    MemberRef = 3,
}
impl CodedTokenTarget for CustomAttributeTypeToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 3;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.custom_attribute_type
    }
}

/// A coded index to where a TypeRef's type is defined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum ResolutionScopeToken {
    /// This module.
    Module,
    /// Another module of this assembly.
    ModuleRef,
    /// Another assembly.
    AssemblyRef,
    /// The enclosing type, for a nested type.
    TypeRef,
}
impl CodedTokenTarget for ResolutionScopeToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 2;
    #[inline(always)]
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.resolution_scope
    }
}

/// A coded index to the owner of a generic parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum TypeOrMethodDefToken {
    /// A generic type.
    TypeDef,
    /// A generic method.
    Method,
}
impl CodedTokenTarget for TypeOrMethodDefToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 1;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.type_or_method_def
    }
}

/// A coded index to what a Portable PDB CustomDebugInformation row is attached
/// to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, FromRepr)]
#[repr(u32)]
pub enum HasCustomDebugInformationToken {
    /// A method.
    Method,
    /// A field.
    Field,
    /// A type from another module or assembly.
    TypeRef,
    /// A type defined in this module.
    TypeDef,
    /// A parameter or return value.
    Param,
    /// A type's implementation of an interface.
    InterfaceImpl,
    /// A referenced method or field.
    MemberRef,
    /// This module.
    Module,
    /// A security declaration.
    DeclSecurity,
    /// A property.
    Property,
    /// An event.
    Event,
    /// A standalone signature.
    StandAloneSig,
    /// A referenced module.
    ModuleRef,
    /// A constructed type.
    TypeSpec,
    /// This assembly.
    Assembly,
    /// A referenced assembly.
    AssemblyRef,
    /// A file of this assembly.
    File,
    /// An exported type.
    ExportedType,
    /// A resource.
    ManifestResource,
    /// A generic parameter.
    GenericParam,
    /// A generic parameter constraint.
    GenericParamConstraint,
    /// A generic method instance.
    MethodSpec,
    /// A source document.
    Document,
    /// A local scope.
    LocalScope,
    /// A local variable.
    LocalVariable,
    /// A local constant.
    LocalConstant,
    /// An import scope.
    ImportScope,
}
impl CodedTokenTarget for HasCustomDebugInformationToken {
    fn from_tag(tag: u32) -> Option<Self> {
        Self::from_repr(tag)
    }
    fn tag(self) -> u32 {
        self as u32
    }
    const BITS: usize = 5;
    fn token_size(sizes: &CodedTokenSizes) -> ValueSize {
        sizes.has_custom_debug_information
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::md::streams::tables_stream::metadata::{TableRowCount, TableRows};

    /// A row count large enough that `max_row << bits` overflows `u32` (so the
    /// old shift would panic in debug / wrap to Small in release). The size must
    /// be computed without the overflowing shift and come out Big.
    #[test]
    fn huge_row_count_sizes_coded_column_as_big_without_overflow() {
        // `TypeDefOrRef` has a 2-bit tag; 0x4000_0000 << 2 == 0x1_0000_0000,
        // which does not fit in a `u32`.
        let rows = TableRows {
            type_def: TableRowCount(0x4000_0000),
            ..TableRows::default()
        };

        assert_eq!(
            CodedTokenSizes::from_header(&rows).type_def_or_ref,
            ValueSize::Big,
        );
    }

    /// The boundary is exact: `0xFFFF >> bits` rows stay Small, one more is Big.
    #[test]
    fn coded_column_size_boundary_is_exact() {
        for bits in 0..=5u32 {
            let largest_small = u16::MAX as u32 >> bits;

            let small = TableRows {
                type_def: TableRowCount(largest_small),
                ..TableRows::default()
            };
            let big = TableRows {
                type_def: TableRowCount(largest_small + 1),
                ..TableRows::default()
            };

            // Reuse the inner helper via `TypeDefOrRef` only when `bits == 2`;
            // for the rest assert the pure arithmetic the fix relies on.
            if bits == TypeDefOrRefToken::BITS as u32 {
                assert_eq!(
                    CodedTokenSizes::from_header(&small).type_def_or_ref,
                    ValueSize::Small,
                );
                assert_eq!(
                    CodedTokenSizes::from_header(&big).type_def_or_ref,
                    ValueSize::Big,
                );
            }

            assert!((largest_small << bits) <= u16::MAX as u32);
            assert!(((largest_small as u64 + 1) << bits) > u16::MAX as u64);
        }
    }

    /// Tags ECMA-335 reserves but no table uses decode to an error.
    #[test]
    fn unused_tags_are_errors() {
        for tag in [0, 1, 4, 5, 6, 7] {
            assert!(CodedToken::<CustomAttributeTypeToken>::decode(1 << 3 | tag).is_err());
        }
        assert_eq!(
            CodedToken::<CustomAttributeTypeToken>::decode(1 << 3 | 2).unwrap(),
            CodedToken::new(CustomAttributeTypeToken::Method, 1)
        );
        assert_eq!(
            CodedToken::<CustomAttributeTypeToken>::decode(1 << 3 | 3).unwrap(),
            CodedToken::new(CustomAttributeTypeToken::MemberRef, 1)
        );
        for tag in [22, 23] {
            assert!(CodedToken::<HasCustomAttributeToken>::decode(1 << 5 | tag).is_err());
        }
    }
}
