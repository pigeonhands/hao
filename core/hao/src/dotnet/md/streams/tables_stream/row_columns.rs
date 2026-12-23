//! The columns of each table row in on-disk order: the one list the row
//! readers, the row sizes and the writer's row encoders are generated from.

use super::{
    coded_tokens::{CodedToken, CodedTokenTarget},
    reader::TablesStreamReader,
    streams_offsets::*,
    table_index::TableIndex,
    tables::*,
    MetadataTableRow, TableOffsetSize,
};
use crate::{
    dotnet::md::calculator::{CalculateTableSize, SizeCalculator},
    error::{HaoError, Result},
    io::ReadData,
};

/// Calls `$callback! { plain: [...] single_row: [...] custom_read: [...] }`
/// with every row type hao writes as `Row { column, ... }`, columns in on-disk
/// order. A column tagged `@list` is a member run-list start.
///
/// `plain` rows are read column by column. So are `single_row` rows, given as
/// `Row { column, ... } in table: "error"`, once the header's `table` is known
/// to have exactly one row. `custom_read` rows have a hand-written reader in
/// [`tables`](super::tables) (a column that only some stream versions have)
/// and list just the columns that are written.
macro_rules! for_each_row_columns {
    ($callback:ident) => {
        $callback! {
            plain: [
                TypeRefTableRow { resolution_scope, name, namespace }
                TypeDefTableRow { flags, name, namespace, extends, field_list @list, method_list @list }
                FieldPtrTableRow { field }
                FieldTableRow { flags, name, signature }
                MethodPtrTableRow { method }
                MethodTableRow { rva, impl_flags, flags, name, signature, param_list @list }
                ParamPtrTableRow { param }
                ParamTableRow { flags, sequence, name }
                InterfaceImplTableRow { class, interface }
                MemberRefTableRow { class, name, signature }
                ConstantTableRow { ty, padding, parent, value }
                CustomAttributeTableRow { parent, ty, value }
                FieldMarshalTableRow { parent, native_type }
                DeclSecurityTableRow { action, parent, permission_set }
                ClassLayoutTableRow { packing_size, class_size, parent }
                FieldLayoutTableRow { offset, field }
                StandAloneSigTableRow { signature }
                EventMapTableRow { parent, event_list @list }
                EventPtrTableRow { event }
                EventTableRow { event_flags, name, event_type }
                PropertyMapTableRow { parent, property_list @list }
                PropertyPtrTableRow { property }
                PropertyTableRow { prop_flags, name, ty }
                MethodSemanticsTableRow { semantic, method, association }
                MethodImplTableRow { class, method_body, method_declaration }
                ModuleRefTableRow { name }
                TypeSpecTableRow { signature }
                ImplMapTableRow { mapping_flags, member_forwarded, import_name, import_scope }
                FieldRVATableRow { rva, field }
                AssemblyRefTableRow { major_version, minor_version, build_number, revision_number, flags, public_key_or_token, name, locale, hash_value }
                FileTableRow { flags, name, hash_value }
                ExportedTypeTableRow { flags, type_def_id, type_name, type_namespace, implementation }
                ManifestResourceTableRow { offset, flags, name, implementation }
                NestedClassTableRow { nested_class, enclosing_class }
                MethodSpecTableRow { method, instantiation }
                GenericParamConstraintTableRow { owner, constraint }
            ]
            single_row: [
                ModulesTableRow { generation, name, mvid, enc_id, enc_base_id }
                    in module: "Module table should have exactly one entry"
                AssemblyTableRow { hash_alg_id, major_version, minor_version, build_number, revision_number, flags, public_key, name, locale }
                    in assembly: "Assembly table should have exactly one entry"
            ]
            custom_read: [
                GenericParamTableRow { number, flags, owner, name }
            ]
        }
    };
}
pub(crate) use for_each_row_columns;

/// How many bytes a column type takes in a tables stream.
pub(crate) trait ColumnWidth {
    fn column_width(calculator: &SizeCalculator) -> usize;
}

macro_rules! fixed_width_columns {
    ($($column:ty),* $(,)?) => {$(
        impl ColumnWidth for $column {
            fn column_width(_calculator: &SizeCalculator) -> usize {
                std::mem::size_of::<$column>()
            }
        }
    )*};
}

macro_rules! flag_columns {
    ($($flags:ty),* $(,)?) => {$(
        fixed_width_columns!($flags);

        impl<'a> ReadData<$flags> for TablesStreamReader<'a> {
            fn read(&mut self) -> Result<$flags> {
                Ok(<$flags>::from_bits_retain(self.read()?))
            }
        }
    )*};
}

macro_rules! heap_offset_columns {
    ($($offset:ty),* $(,)?) => {$(
        impl ColumnWidth for $offset {
            fn column_width(calculator: &SizeCalculator) -> usize {
                <$offset>::streams_offset_size(calculator.flags).byte_size()
            }
        }
    )*};
}

fixed_width_columns!(u8, u16, u32);
flag_columns!(
    TypeAttributes,
    FieldFlags,
    MethodImplFlags,
    MethodFlags,
    ParamFlags,
    EventFlags,
    PropertyFlags,
    MethodSemanticsFlags,
    PInvokeMapFlags,
    AssemblyFlags,
    FileFlags,
    ManifestResourceFlags,
    GenericParamFlags,
);
heap_offset_columns!(
    StringsStreamOffset,
    BlobStreamOffset,
    BlobStreamOffsetTypeSpec,
    GuidStreamOffset,
);

impl<T: MetadataTableRow> ColumnWidth for TableIndex<T> {
    fn column_width(calculator: &SizeCalculator) -> usize {
        Self::table_offset_size(calculator.rows).byte_size()
    }
}

impl<T: CodedTokenTarget> ColumnWidth for CodedToken<T> {
    fn column_width(calculator: &SizeCalculator) -> usize {
        T::token_size(calculator.coded_tokens_sizes).byte_size()
    }
}

/// The width of the column `_column` projects out of a row.
fn width_of<Row, Column: ColumnWidth>(
    _column: fn(&Row) -> &Column,
    calculator: &SizeCalculator,
) -> usize {
    Column::column_width(calculator)
}

macro_rules! row_readers {
    (
        plain: [$($plain:ident $plain_columns:tt)*]
        single_row: [$($single:ident $single_columns:tt in $table:ident: $error:literal)*]
        custom_read: [$($custom_read:tt)*]
    ) => {
        $(row_readers!(@row $plain $plain_columns);)*
        $(row_readers!(@row $single $single_columns in $table: $error);)*
    };
    (@row $row:ident { $($field:ident $(@$list:ident)?),* } $(in $table:ident: $error:literal)?) => {
        impl<'a> CalculateTableSize<$row> for SizeCalculator<'a> {
            fn calculate_table_size_bytes(&self) -> usize {
                0 $(+ width_of(|row: &$row| &row.$field, self))*
            }
        }

        impl<'a> ReadData<$row> for TablesStreamReader<'a> {
            fn read(&mut self) -> Result<$row> {
                $(if self.header.table_locations.$table.rows != 1 {
                    return Err(HaoError::BadImageFormat($error));
                })?
                Ok($row {
                    $($field: self.read()?,)*
                })
            }
        }
    };
}
for_each_row_columns!(row_readers);
