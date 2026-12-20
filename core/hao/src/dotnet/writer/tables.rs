use super::{err, MetadataTable, Rows};
use crate::dotnet::md::{
    streams::tables_stream::{
        coded_tokens::{CodedToken, CodedTokenSizes, CodedTokenTarget, *},
        metadata::TableRows,
        *,
    },
    MDStreamFlags,
};
use crate::error::Result;

pub(crate) struct RowWriter<'a> {
    pub buf: Vec<u8>,
    pub rows: &'a TableRows,
    pub flags: MDStreamFlags,
    pub coded: &'a CodedTokenSizes,
    /// The first value too large for the 2-byte column it was written to.
    /// Column widths follow the row counts and heap sizes, so this is only hit
    /// by a run-list start one past a table of exactly 0xFFFF rows, or by a
    /// hook writing an out-of-range value.
    pub overflow: Option<u32>,
}

impl RowWriter<'_> {
    fn sized(&mut self, size: ValueSize, value: u32) {
        match size {
            ValueSize::Small => {
                if value > 0xFFFF && self.overflow.is_none() {
                    self.overflow = Some(value);
                }
                self.buf.extend_from_slice(&(value as u16).to_le_bytes())
            }
            ValueSize::Big => self.buf.extend_from_slice(&value.to_le_bytes()),
        }
    }
}

pub(crate) trait Column {
    fn write_column(&self, w: &mut RowWriter);
}

impl Column for u8 {
    fn write_column(&self, w: &mut RowWriter) {
        w.buf.push(*self);
    }
}

impl Column for u16 {
    fn write_column(&self, w: &mut RowWriter) {
        w.buf.extend_from_slice(&self.to_le_bytes());
    }
}

impl Column for u32 {
    fn write_column(&self, w: &mut RowWriter) {
        w.buf.extend_from_slice(&self.to_le_bytes());
    }
}

impl<T: CodedTokenTarget> Column for CodedToken<T> {
    fn write_column(&self, w: &mut RowWriter) {
        w.sized(T::token_size(w.coded), self.encode());
    }
}

macro_rules! heap_columns {
    ($($t:ty),*) => {$(
        impl Column for $t {
            fn write_column(&self, w: &mut RowWriter) {
                w.sized(<$t>::streams_offset_size(w.flags), self.0);
            }
        }
    )*};
}

macro_rules! table_columns {
    ($($t:ty => $table:ident),* $(,)?) => {$(
        impl Column for $t {
            fn write_column(&self, w: &mut RowWriter) {
                w.sized(<$t>::table_offset_size(w.rows), self.0);
            }
        }
        impl ValidateColumn for $t {
            fn validate_column(&self, cx: &ValidateCx) -> Result<()> {
                cx.table(MetadataTable::$table, self.0)
            }
        }
        impl ValidateListColumn for $t {
            fn validate_list_column(&self, cx: &ValidateCx) -> Result<()> {
                cx.run_list(MetadataTable::$table, self.0)
            }
        }
    )*};
}

macro_rules! flag_columns {
    ($($t:ty),*) => {$(
        impl Column for $t {
            fn write_column(&self, w: &mut RowWriter) {
                self.bits().write_column(w);
            }
        }
        impl ValidateColumn for $t {
            fn validate_column(&self, _cx: &ValidateCx) -> Result<()> {
                Ok(())
            }
        }
    )*};
}

heap_columns!(
    StringsStreamOffset,
    BlobStreamOffset,
    BlobStreamOffsetTypeSpec,
    GuidStreamOffset
);
table_columns!(
    TypeDefTableOffset => TypeDef,
    FieldTableOffset => Field,
    MethodTableOffset => Method,
    ParamTableOffset => Param,
    EventTableOffset => Event,
    PropertyTableOffset => Property,
    ModuleRefTableOffset => ModuleRef,
    GenericParamTableOffset => GenericParam
);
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
    GenericParamFlags
);

pub(crate) trait WriteRow {
    fn write_row(&self, w: &mut RowWriter);
}

/// Structural self-check for a row: every typed column is in range (see
/// [`ValidateColumn`]). Generated per row type off the same column enumeration
/// as [`WriteRow`].
pub(crate) trait ValidateRow {
    fn validate_row(&self, cx: &ValidateCx) -> Result<()>;
}

/// Lists each row type's columns in on-disk order. A column tagged `@list` is a
/// member run-list start, validated with the one-past-the-end sentinel allowed.
macro_rules! rows {
    ($($row:ty { $($field:ident $(@$list:ident)?),* })*) => {$(
        impl WriteRow for $row {
            fn write_row(&self, w: &mut RowWriter) {
                $(self.$field.write_column(w);)*
            }
        }
        impl ValidateRow for $row {
            fn validate_row(&self, cx: &ValidateCx) -> Result<()> {
                $(rows!(@validate self, cx, $field $($list)?);)*
                Ok(())
            }
        }
    )*};
    (@validate $row:ident, $cx:ident, $field:ident) => {
        $row.$field.validate_column($cx)?
    };
    (@validate $row:ident, $cx:ident, $field:ident list) => {
        $row.$field.validate_list_column($cx)?
    };
}

rows! {
    ModulesTableRow { generation, name, mvid, enc_id, enc_base_id }
    TypeRefTableRow { resolution_scope, name, namespace }
    TypeDefTableRow { flags, name, namespace, extends, field_list @list, method_list @list }
    FieldTableRow { flags, name, signature }
    MethodTableRow { rva, impl_flags, flags, name, signature, param_list @list }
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
    EventTableRow { event_flags, name, event_type }
    PropertyMapTableRow { parent, property_list @list }
    PropertyTableRow { prop_flags, name, ty }
    MethodSemanticsTableRow { semantic, method, association }
    MethodImplTableRow { class, method_body, method_declaration }
    ModuleRefTableRow { name }
    TypeSpecTableRow { signature }
    ImplMapTableRow { mapping_flags, member_forwarded, import_name, import_scope }
    FieldRVATableRow { rva, field }
    AssemblyTableRow { hash_alg_id, major_version, minor_version, build_number, revision_number, flags, public_key, name, locale }
    AssemblyRefTableRow { major_version, minor_version, build_number, revision_number, flags, public_key_or_token, name, locale, hash_value }
    FileTableRow { flags, name, hash_value }
    ExportedTypeTableRow { flags, type_def_id, type_name, type_namespace, implementation }
    ManifestResourceTableRow { offset, flags, name, implementation }
    NestedClassTableRow { nested_class, enclosing_class }
    GenericParamTableRow { number, flags, owner, name }
    MethodSpecTableRow { method, instantiation }
    GenericParamConstraintTableRow { owner, constraint }
}

/// Read-only context for [`ValidateColumn`]: the assembled heap sizes and the
/// current table row counts, so a column can be checked against what the image
/// will actually contain.
pub(crate) struct ValidateCx<'a> {
    pub rows: &'a Rows,
    pub strings_len: u32,
    pub blob_len: u32,
    pub guid_count: u32,
}

impl ValidateCx<'_> {
    fn heap(&self, heap: &str, offset: u32, len: u32) -> Result<()> {
        if offset >= len {
            return Err(err(format!(
                "metadata validation: {heap} offset {offset} is out of range \
                 (heap is {len} bytes)"
            )));
        }
        Ok(())
    }

    fn guid(&self, index: u32) -> Result<()> {
        // A `#GUID` column is a 1-based index (0 = null); the heap holds
        // `guid_count` entries, so the largest valid index equals the count.
        if index > self.guid_count {
            return Err(err(format!(
                "metadata validation: #GUID index {index} is out of range \
                 ({} guids)",
                self.guid_count
            )));
        }
        Ok(())
    }

    /// A table index or coded token: a 1-based rid, 0 being the null
    /// reference, that must name an existing row.
    fn table(&self, table: MetadataTable, rid: u32) -> Result<()> {
        self.rid_at_most(table, rid, 0)
    }

    /// A member run-list start (field_list, method_list, param_list,
    /// property_list, event_list). Its upper bound is `count + 1`: an owner with
    /// an empty trailing run points one past the last child row, which hao
    /// emits for e.g. a last type with no fields. Any other column at
    /// `count + 1` is dangling.
    fn run_list(&self, table: MetadataTable, rid: u32) -> Result<()> {
        self.rid_at_most(table, rid, 1)
    }

    fn rid_at_most(&self, table: MetadataTable, rid: u32, past_end: u32) -> Result<()> {
        if rid == 0 {
            return Ok(());
        }
        let count = self.rows.table_len(table) as u32;
        if rid > count + past_end {
            return Err(err(format!(
                "metadata validation: {table:?} index {rid} is out of range \
                 ({count} rows)"
            )));
        }
        Ok(())
    }
}

/// Range-checks one typed column against a [`ValidateCx`]. Columns that carry no
/// reference (plain integers and bitflags) always pass; heap offsets, table
/// indexes and coded tokens must point at something the image contains.
pub(crate) trait ValidateColumn {
    fn validate_column(&self, cx: &ValidateCx) -> Result<()>;
}

/// Range-checks a member run-list column, which may also hold the
/// one-past-the-end sentinel (see [`ValidateCx::run_list`]).
pub(crate) trait ValidateListColumn {
    fn validate_list_column(&self, cx: &ValidateCx) -> Result<()>;
}

macro_rules! trivial_validate {
    ($($t:ty),* $(,)?) => {$(
        impl ValidateColumn for $t {
            fn validate_column(&self, _cx: &ValidateCx) -> Result<()> {
                Ok(())
            }
        }
    )*};
}
trivial_validate!(u8, u16, u32);

impl ValidateColumn for StringsStreamOffset {
    fn validate_column(&self, cx: &ValidateCx) -> Result<()> {
        cx.heap("#Strings", self.0, cx.strings_len)
    }
}
impl ValidateColumn for BlobStreamOffset {
    fn validate_column(&self, cx: &ValidateCx) -> Result<()> {
        cx.heap("#Blob", self.0, cx.blob_len)
    }
}
impl ValidateColumn for BlobStreamOffsetTypeSpec {
    fn validate_column(&self, cx: &ValidateCx) -> Result<()> {
        cx.heap("#Blob", self.0, cx.blob_len)
    }
}
impl ValidateColumn for GuidStreamOffset {
    fn validate_column(&self, cx: &ValidateCx) -> Result<()> {
        cx.guid(self.0)
    }
}

impl<T: CodedTokenTable> ValidateColumn for CodedToken<T> {
    fn validate_column(&self, cx: &ValidateCx) -> Result<()> {
        match self.target.metadata_table() {
            Some(table) => cx.table(table, self.rid),
            // A tag no table uses, or a Portable-PDB-only table hao never
            // writes: nothing to range-check against.
            None => Ok(()),
        }
    }
}

/// Maps a coded-token target variant to the [`MetadataTable`] it indexes, so a
/// [`CodedToken`] column can be range-checked. Unused tags (and the
/// Portable-PDB-only tables hao does not write) map to `None`.
pub(crate) trait CodedTokenTable: CodedTokenTarget {
    fn metadata_table(self) -> Option<MetadataTable>;
}

macro_rules! coded_token_tables {
    ($($ty:ident { $($variant:ident $(=> $table:ident)?),* $(,)? })*) => {$(
        impl CodedTokenTable for $ty {
            fn metadata_table(self) -> Option<MetadataTable> {
                match self {
                    $( $ty::$variant => coded_token_tables!(@map $($table)?), )*
                }
            }
        }
    )*};
    (@map $table:ident) => { Some(MetadataTable::$table) };
    (@map) => { None };
}

coded_token_tables! {
    TypeDefOrRefToken { TypeDef => TypeDef, TypeRef => TypeRef, TypeSpec => TypeSpec }
    HasConstantToken { Field => Field, Param => Param, Property => Property }
    HasCustomAttributeToken {
        Method => Method, Field => Field, TypeRef => TypeRef, TypeDef => TypeDef,
        Param => Param, InterfaceImpl => InterfaceImpl, MemberRef => MemberRef,
        Module => Module, DeclSecurity => DeclSecurity, Property => Property,
        Event => Event, StandAloneSig => StandAloneSig, ModuleRef => ModuleRef,
        TypeSpec => TypeSpec, Assembly => Assembly, AssemblyRef => AssemblyRef,
        File => File, ExportedType => ExportedType,
        ManifestResource => ManifestResource, GenericParam => GenericParam,
        GenericParamConstraint => GenericParamConstraint, MethodSpec => MethodSpec,
        Unused1, Unused2,
    }
    HasFieldMarshalToken { Field => Field, Param => Param }
    HasDeclSecurityToken { TypeDef => TypeDef, Method => Method, Assembly => Assembly }
    MemberRefParentToken {
        TypeDef => TypeDef, TypeRef => TypeRef, ModuleRef => ModuleRef,
        Method => Method, TypeSpec => TypeSpec,
    }
    HasSemanticToken { Event => Event, Property => Property }
    MethodDefOrRefToken { Method => Method, MemberRef => MemberRef }
    MemberForwardedToken { Field => Field, Method => Method }
    ImplementationToken {
        File => File, AssemblyRef => AssemblyRef, ExportedType => ExportedType,
    }
    CustomAttributeTypeToken {
        Unused1, Unused2, Method => Method, MemberRef => MemberRef, Unused3,
    }
    ResolutionScopeToken {
        Module => Module, ModuleRef => ModuleRef, AssemblyRef => AssemblyRef,
        TypeRef => TypeRef,
    }
    TypeOrMethodDefToken { TypeDef => TypeDef, Method => Method }
}
