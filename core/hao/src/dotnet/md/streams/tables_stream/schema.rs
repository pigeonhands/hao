//! The one list of metadata tables everything else is generated from, and the
//! [`MetadataTableRow`] trait linking each row type to its table.
//!
//! `for_each_metadata_table!` hands every table, in table-number order, to a
//! callback macro. The row counts ([`TableRows`]), the table layout
//! ([`TableLocations`]), the `Valid`/`Sorted` masks ([`TableExistsFlags`]) and
//! the writer's row store are all built from it, so adding a table is one line
//! here plus its row type.

use super::{
    metadata::{TableLocations, TableRowCount, TableRows},
    tables::*,
    TableLocation,
};

/// Calls `$callback! { $($prefix)* <tables> }` with every metadata table in
/// table-number order (ECMA-335 §II.22 and the Portable PDB tables). Each
/// table is:
///
/// ```text
/// number Variant ValidFlag field RowType IndexType
///     [write rows_accessor rows_mut_accessor] | [read_only]  "Spec name: description.",
/// ```
///
/// - `Variant` names the table in [`MetadataTable`](crate::dotnet::MetadataTable);
///   `ValidFlag` is its [`TableExistsFlags`] constant;
/// - `field` is its field in [`TableRows`] and [`TableLocations`];
/// - `IndexType` is the name of the column type indexing into it;
/// - `write` tables are the ones hao's writer emits into a module's metadata,
///   with the [`MetadataEdit`](crate::dotnet::MetadataEdit) accessors for
///   their rows; `read_only` tables are only ever read.
macro_rules! for_each_metadata_table {
    ($callback:ident $($prefix:tt)*) => {
        $callback! {
            $($prefix)*
            0x00 Module                 Module                 module                   ModulesTableRow                ModuleTableOffset
                [write module_rows module_rows_mut] "Module: this module's name and MVID.",
            0x01 TypeRef                TypeRef                type_ref                 TypeRefTableRow                TypeRefTableOffset
                [write type_ref_rows type_ref_rows_mut] "TypeRef: types from other modules and assemblies.",
            0x02 TypeDef                TypeDef                type_def                 TypeDefTableRow                TypeDefTableOffset
                [write type_def_rows type_def_rows_mut] "TypeDef: types defined in this module.",
            0x03 FieldPtr               FieldPtr               field_ptr                FieldPtrTableRow               FieldPtrTableOffset
                [write field_ptr_rows field_ptr_rows_mut] "FieldPtr: field indirection, in unoptimized `#-` metadata only.",
            0x04 Field                  Field                  field                    FieldTableRow                  FieldTableOffset
                [write field_rows field_rows_mut] "Field: fields defined in this module.",
            0x05 MethodPtr              MethodPtr              method_ptr               MethodPtrTableRow              MethodPtrTableOffset
                [write method_ptr_rows method_ptr_rows_mut] "MethodPtr: method indirection, in unoptimized `#-` metadata only.",
            0x06 Method                 Method                 method                   MethodTableRow                 MethodTableOffset
                [write method_rows method_rows_mut] "MethodDef: methods defined in this module.",
            0x07 ParamPtr               ParamPtr               param_ptr                ParamPtrTableRow               ParamPtrTableOffset
                [write param_ptr_rows param_ptr_rows_mut] "ParamPtr: parameter indirection, in unoptimized `#-` metadata only.",
            0x08 Param                  Param                  param                    ParamTableRow                  ParamTableOffset
                [write param_rows param_rows_mut] "Param: parameter names and flags.",
            0x09 InterfaceImpl          InterfaceImpl          interface_impl           InterfaceImplTableRow          InterfaceImplTableOffset
                [write interface_impl_rows interface_impl_rows_mut] "InterfaceImpl: the interfaces each type implements.",
            0x0A MemberRef              MemberRef              member_ref               MemberRefTableRow              MemberRefTableOffset
                [write member_ref_rows member_ref_rows_mut] "MemberRef: references to methods and fields of other types.",
            0x0B Constant               Constant               constant                 ConstantTableRow               ConstantTableOffset
                [write constant_rows constant_rows_mut] "Constant: default values of fields, parameters and properties.",
            0x0C CustomAttribute        CustomAttribute        custom_attribute         CustomAttributeTableRow        CustomAttributeTableOffset
                [write custom_attribute_rows custom_attribute_rows_mut] "CustomAttribute: custom attributes.",
            0x0D FieldMarshal           FieldMarshal           field_marshal            FieldMarshalTableRow           FieldMarshalTableOffset
                [write field_marshal_rows field_marshal_rows_mut] "FieldMarshal: native marshalling of fields and parameters.",
            0x0E DeclSecurity           DeclSecurity           decl_security            DeclSecurityTableRow           DeclSecurityTableOffset
                [write decl_security_rows decl_security_rows_mut] "DeclSecurity: declarative security attributes.",
            0x0F ClassLayout            ClassLayout            class_layout             ClassLayoutTableRow            ClassLayoutTableOffset
                [write class_layout_rows class_layout_rows_mut] "ClassLayout: explicit packing and size of types.",
            0x10 FieldLayout            FieldLayout            field_layout             FieldLayoutTableRow            FieldLayoutTableOffset
                [write field_layout_rows field_layout_rows_mut] "FieldLayout: explicit field offsets.",
            0x11 StandAloneSig          StandAloneSig          stand_alone_sig          StandAloneSigTableRow          StandAloneSigTableOffset
                [write stand_alone_sig_rows stand_alone_sig_rows_mut] "StandAloneSig: local variable and `calli` signatures.",
            0x12 EventMap               EventMap               event_map                EventMapTableRow               EventMapTableOffset
                [write event_map_rows event_map_rows_mut] "EventMap: which events each type owns.",
            0x13 EventPtr               EventPtr               event_ptr                EventPtrTableRow               EventPtrTableOffset
                [write event_ptr_rows event_ptr_rows_mut] "EventPtr: event indirection, in unoptimized `#-` metadata only.",
            0x14 Event                  Event                  event                    EventTableRow                  EventTableOffset
                [write event_rows event_rows_mut] "Event: events.",
            0x15 PropertyMap            PropertyMap            property_map             PropertyMapTableRow            PropertyMapTableOffset
                [write property_map_rows property_map_rows_mut] "PropertyMap: which properties each type owns.",
            0x16 PropertyPtr            PropertyPtr            property_ptr             PropertyPtrTableRow            PropertyPtrTableOffset
                [write property_ptr_rows property_ptr_rows_mut] "PropertyPtr: property indirection, in unoptimized `#-` metadata only.",
            0x17 Property               Property               property                 PropertyTableRow               PropertyTableOffset
                [write property_rows property_rows_mut] "Property: properties.",
            0x18 MethodSemantics        MethodSemantics        method_semantics         MethodSemanticsTableRow        MethodSemanticsTableOffset
                [write method_semantics_rows method_semantics_rows_mut] "MethodSemantics: property and event accessors.",
            0x19 MethodImpl             MethodImpl             method_impl              MethodImplTableRow             MethodImplTableOffset
                [write method_impl_rows method_impl_rows_mut] "MethodImpl: explicit overrides.",
            0x1A ModuleRef              ModuleRef              module_ref               ModuleRefTableRow              ModuleRefTableOffset
                [write module_ref_rows module_ref_rows_mut] "ModuleRef: referenced modules and native libraries.",
            0x1B TypeSpec               TypeSpec               type_spec                TypeSpecTableRow               TypeSpecTableOffset
                [write type_spec_rows type_spec_rows_mut] "TypeSpec: constructed types: generic instances, arrays, pointers.",
            0x1C ImplMap                ImplMap                impl_map                 ImplMapTableRow                ImplMapTableOffset
                [write impl_map_rows impl_map_rows_mut] "ImplMap: P/Invoke mappings.",
            0x1D FieldRVA               FieldRva               field_rva                FieldRVATableRow               FieldRVATableOffset
                [write field_rva_rows field_rva_rows_mut] "FieldRVA: initial data of fields.",
            0x1E EncLog                 EncLog                 enc_log                  ENCLogTableRow                 ENCLogTableOffset
                [read_only] "ENCLog: the Edit and Continue log.",
            0x1F EncMap                 EncMap                 enc_map                  ENCMapTableRow                 ENCMapTableOffset
                [read_only] "ENCMap: the Edit and Continue token map.",
            0x20 Assembly               Assembly               assembly                 AssemblyTableRow               AssemblyTableOffset
                [write assembly_rows assembly_rows_mut] "Assembly: this assembly's name, version and key.",
            0x21 AssemblyProcessor      AssemblyProcessor      assembly_processor       AssemblyProcessorTableRow      AssemblyProcessorTableOffset
                [read_only] "AssemblyProcessor: unused; ignored by the runtime.",
            0x22 AssemblyOs             AssemblyOs             assembly_os              AssemblyOSTableRow             AssemblyOSTableOffset
                [read_only] "AssemblyOS: unused; ignored by the runtime.",
            0x23 AssemblyRef            AssemblyRef            assembly_ref             AssemblyRefTableRow            AssemblyRefTableOffset
                [write assembly_ref_rows assembly_ref_rows_mut] "AssemblyRef: referenced assemblies.",
            0x24 AssemblyRefProcessor   AssemblyRefProcessor   assembly_ref_processor   AssemblyRefProcessorTableRow   AssemblyRefProcessorTableOffset
                [read_only] "AssemblyRefProcessor: unused; ignored by the runtime.",
            0x25 AssemblyRefOs          AssemblyRefOs          assembly_ref_os          AssemblyRefOSTableRow          AssemblyRefOSTableOffset
                [read_only] "AssemblyRefOS: unused; ignored by the runtime.",
            0x26 File                   File                   file                     FileTableRow                   FileTableOffset
                [write file_rows file_rows_mut] "File: the other files of a multi-file assembly.",
            0x27 ExportedType           ExportedType           exported_type            ExportedTypeTableRow           ExportedTypeTableOffset
                [write exported_type_rows exported_type_rows_mut] "ExportedType: exported and forwarded types.",
            0x28 ManifestResource       ManifestResource       manifest_resource        ManifestResourceTableRow       ManifestResourceTableOffset
                [write manifest_resource_rows manifest_resource_rows_mut] "ManifestResource: embedded and linked resources.",
            0x29 NestedClass            NestedClass            nested_class             NestedClassTableRow            NestedClassTableOffset
                [write nested_class_rows nested_class_rows_mut] "NestedClass: the enclosing type of each nested type.",
            0x2A GenericParam           GenericParam           generic_param            GenericParamTableRow           GenericParamTableOffset
                [write generic_param_rows generic_param_rows_mut] "GenericParam: generic parameters of types and methods.",
            0x2B MethodSpec             MethodSpec             method_spec              MethodSpecTableRow             MethodSpecTableOffset
                [write method_spec_rows method_spec_rows_mut] "MethodSpec: generic method instances.",
            0x2C GenericParamConstraint GenericParamConstraint generic_param_constraint GenericParamConstraintTableRow GenericParamConstraintTableOffset
                [write generic_param_constraint_rows generic_param_constraint_rows_mut] "GenericParamConstraint: constraints on generic parameters.",
            0x30 Document               Document               document                 DocumentTableRow               DocumentTableRowOffset
                [read_only] "Document: Portable PDB: source files.",
            0x31 MethodDebugInformation MethodDebugInformation method_debug_information MethodDebugInformationTableRow MethodDebugInformationTableOffset
                [read_only] "MethodDebugInformation: Portable PDB: sequence points.",
            0x32 LocalScope             LocalScope             local_scope              LocalScopeTableRow             LocalScopeTableOffset
                [read_only] "LocalScope: Portable PDB: local variable scopes.",
            0x33 LocalVariable          LocalVariable          local_variable           LocalVariableTableRow          LocalVariableTableOffset
                [read_only] "LocalVariable: Portable PDB: local variable names.",
            0x34 LocalConstant          LocalConstant          local_constant           LocalConstantTableRow          LocalConstantTableOffset
                [read_only] "LocalConstant: Portable PDB: local constants.",
            0x35 ImportScope            ImportScope            import_scope             ImportScopeTableRow            ImportScopeTableOffset
                [read_only] "ImportScope: Portable PDB: namespace imports.",
            0x36 StateMachineMethod     StateMachineMethod     state_machine_method     StateMachineMethodTableRow     StateMachineMethodTableOffset
                [read_only] "StateMachineMethod: Portable PDB: async and iterator kickoff methods.",
            0x37 CustomDebugInformation CustomDebugInformation custom_debug_information CustomDebugInformationTableRow CustomDebugInformationTableOffset
                [read_only] "CustomDebugInformation: Portable PDB: custom debug information.",
        }
    };
}

pub(crate) use for_each_metadata_table;

/// Splits the table list into the tables hao writes and the ones it only
/// reads, then calls `$callback! { written: [...] read_only: [...] }` with
/// `(number Variant field RowType rows_accessor rows_mut_accessor "doc")` for
/// each written table and `(Variant)` for each read-only one. Start it as
/// `for_each_metadata_table!(split_metadata_tables @split callback [] [])`.
macro_rules! split_metadata_tables {
    (@split $callback:ident [$($written:tt)*] [$($read_only:tt)*]) => {
        $callback! { written: [$($written)*] read_only: [$($read_only)*] }
    };
    (@split $callback:ident [$($written:tt)*] [$($read_only:tt)*]
        $number:literal $variant:ident $flag:ident $field:ident $row:ident $index:ident
            [write $rows_fn:ident $rows_mut_fn:ident] $doc:literal
        $(, $($rest:tt)*)?
    ) => {
        $crate::dotnet::md::streams::tables_stream::split_metadata_tables! {
            @split $callback
            [$($written)* ($number $variant $field $row $rows_fn $rows_mut_fn $doc)]
            [$($read_only)*]
            $($($rest)*)?
        }
    };
    (@split $callback:ident [$($written:tt)*] [$($read_only:tt)*]
        $number:literal $variant:ident $flag:ident $field:ident $row:ident $index:ident
            [read_only] $doc:literal
        $(, $($rest:tt)*)?
    ) => {
        $crate::dotnet::md::streams::tables_stream::split_metadata_tables! {
            @split $callback
            [$($written)*]
            [$($read_only)* ($variant)]
            $($($rest)*)?
        }
    };
}
pub(crate) use split_metadata_tables;

/// A row type of one metadata table: which table it is, and where that table's
/// row count and location are.
pub trait MetadataTableRow: Sized {
    /// The table this is a row of.
    const TABLE: MetadataTable;

    /// The table's row count in `rows`.
    fn rows(rows: &TableRows) -> TableRowCount;

    /// The table's position and row size in `locations`.
    fn location(locations: &TableLocations) -> TableLocation;
}

macro_rules! table_kinds {
    ($(
        $number:literal $variant:ident $flag:ident $field:ident $row:ident $index:ident
            [$($writer:tt)*] $doc:literal
    ),* $(,)?) => {
        /// One metadata table, e.g. to target a table through the mid-build
        /// [`MetadataEdit`](crate::dotnet::MetadataEdit) seam (to duplicate its
        /// last row or override its advertised row count).
        ///
        /// hao writes the ECMA-335 tables a module needs. The `Ptr`
        /// indirection tables are written too, but stay empty unless a
        /// `MetadataEdit` adds rows to them. The others (Edit and Continue,
        /// the unused processor and OS tables, and the Portable PDB tables)
        /// it only reads, so a `MetadataEdit` sees no rows in them.
        ///
        /// This enum is `#[non_exhaustive]`: new tables may be added.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        #[non_exhaustive]
        pub enum MetadataTable {
            $(#[doc = $doc] $variant,)*
        }

        impl MetadataTable {
            /// The table's number: its bit in the tables stream's `Valid` and
            /// `Sorted` masks, and the high byte of its tokens.
            pub const fn number(self) -> u8 {
                match self {
                    $(Self::$variant => $number,)*
                }
            }
        }

        $(
            impl MetadataTableRow for $row {
                const TABLE: MetadataTable = MetadataTable::$variant;

                fn rows(rows: &TableRows) -> TableRowCount {
                    rows.$field
                }

                fn location(locations: &TableLocations) -> TableLocation {
                    locations.$field
                }
            }
        )*
    };
}
for_each_metadata_table!(table_kinds);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::md::streams::tables_stream::metadata::TableExistsFlags;

    #[test]
    fn table_numbers_match_the_valid_mask() {
        macro_rules! check {
            ($(
                $number:literal $variant:ident $flag:ident $field:ident $row:ident $index:ident
                    [$($writer:tt)*] $doc:literal
            ),* $(,)?) => {$(
                assert_eq!(
                    TableExistsFlags::$flag.bits(),
                    1u64 << <$row as MetadataTableRow>::TABLE.number(),
                    stringify!($row),
                );
            )*};
        }
        for_each_metadata_table!(check);
    }
}
