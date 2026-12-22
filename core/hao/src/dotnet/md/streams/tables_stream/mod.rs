//! The `#~` tables stream (ECMA-335 §II.24.2.6): its header, where each table
//! is, and the row types.
//!
//! A row is a `<Table>TableRow` struct, e.g. [`TypeDefTableRow`]. Its columns
//! are typed by what they point at:
//!
//! - heap offsets: [`StringsStreamOffset`], [`BlobStreamOffset`],
//!   [`GuidStreamOffset`];
//! - row indexes into one table, 1-based with 0 for none: [`TableIndex`], with
//!   a `<Table>TableOffset` alias per table, e.g. [`FieldTableOffset`];
//! - [coded indexes](coded_tokens) into one of several tables:
//!   [`CodedToken`](coded_tokens::CodedToken).
//!
//! Each column is 2 or 4 bytes depending on heap and table sizes, which the
//! [`TablesStreamsHeader`] works out.

pub mod coded_tokens;
pub mod metadata;
mod reader;
mod row_columns;
mod schema;
mod streams_offsets;
mod table_index;
mod tables;

use self::{
    coded_tokens::CodedTokenSizes,
    metadata::{TableExistsFlags, TableLocations, TableRowCount, TableRows},
};
use super::Version;
use crate::{
    dotnet::md::MDStreamFlags,
    error::{HaoError, Result},
    io::{DataReader, ReadData, Readable},
};
pub use reader::*;
pub(crate) use row_columns::for_each_row_columns;
pub use schema::*;
pub use streams_offsets::*;
pub use table_index::*;
pub use tables::*;

/// Where one table's rows are in the tables stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TableLocation {
    /// Byte offset of the first row, from the end of the stream header.
    pub start_offset: usize,
    /// Number of rows.
    pub rows: TableRowCount,
    /// Size of one row in bytes, which depends on the column widths.
    pub row_size: usize,
}

/// Width of an index column: 2 or 4 bytes, depending on heap or table sizes.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
pub enum ValueSize {
    /// 2 bytes.
    Small,
    /// 4 bytes.
    Big,
}

impl ValueSize {
    /// The width in bytes: 2 or 4.
    #[inline(always)]
    pub fn byte_size(&self) -> usize {
        match self {
            ValueSize::Big => std::mem::size_of::<u32>(),
            ValueSize::Small => std::mem::size_of::<u16>(),
        }
    }
}

/// The tables stream header, plus the column widths and table layout worked
/// out from it.
#[derive(Debug, Clone)]
pub struct TablesStreamsHeader {
    /// Which tables are present (the `Valid` mask).
    pub valid_tables: TableExistsFlags,
    /// Row count, position and row size of every table.
    pub table_locations: TableLocations,
    /// The row counts that size index columns *into* each table. The same as
    /// the physical counts in `table_locations`, except in a standalone
    /// Portable PDB, where they also carry the type-system tables its `#Pdb`
    /// stream counts.
    pub width_rows: TableRows,
    /// Heap index widths and other flags (the `HeapSizes` byte).
    pub flags: MDStreamFlags,
    /// Schema version, usually 2.0.
    pub version: Version,
    /// Which tables are sorted (the `Sorted` mask).
    pub sorted_tables: TableExistsFlags,
    /// Width of each kind of coded index.
    pub coded_token_sizes: CodedTokenSizes,
}

impl TablesStreamsHeader {
    /// Reads the header. `external_rows`, when present, seeds the *width* counts
    /// (not the physical layout) with row counts for tables not in this stream —
    /// used for a standalone Portable PDB, whose debug tables reference
    /// type-system tables declared only in its `#Pdb` stream.
    fn read(reader: &mut DataReader, external_rows: Option<&TableRows>) -> Result<Self> {
        let _reserved1: u32 = reader.read()?;
        let major_version: u8 = reader.read()?;
        let minor_version: u8 = reader.read()?;
        let flags = MDStreamFlags::from_bits_retain(reader.read()?);
        let _log_2_rid: u8 = reader.read()?;
        let valid_tables = TableExistsFlags::from_bits_retain(reader.read()?);
        let sorted_tables = TableExistsFlags::from_bits_retain(reader.read()?);

        let version = Version(major_version, minor_version);

        // Physical counts come from this stream; width counts additionally carry
        // any referenced-but-absent tables. For ordinary metadata they coincide.
        let physical_rows = TableRows::from_reader(reader, valid_tables)?;
        // The extra dword sits after the row counts, just before the rows.
        if flags.contains(MDStreamFlags::ExtraData) {
            let _extra: u32 = reader.read()?;
        }
        let width_rows = match external_rows {
            Some(external) => {
                let mut rows = physical_rows.clone();
                rows.overlay(external);
                rows
            }
            None => physical_rows.clone(),
        };
        let coded_token_sizes = CodedTokenSizes::from_header(&width_rows);

        let table_locations = TableLocations::from_metadata(
            &physical_rows,
            &width_rows,
            &coded_token_sizes,
            flags,
            version,
        );

        Ok(Self {
            valid_tables,
            coded_token_sizes,
            table_locations,
            width_rows,
            flags,
            version,
            sorted_tables,
        })
    }
}

impl Readable for TablesStreamsHeader {
    fn from_reader(reader: &mut DataReader) -> Result<Self> {
        Self::read(reader, None)
    }
}

/// The `#~` (or `#-`) stream: its header and the row data.
///
/// Only the Module table has a public row iterator ([`modules`](Self::modules));
/// [`Module`](crate::Module) reads the rest.
#[derive(Debug, Clone)]
pub struct TablesStreams<'a> {
    /// The header and the table layout worked out from it.
    pub header: TablesStreamsHeader,
    heap_data: &'a [u8],
}

impl<'a> TablesStreams<'a> {
    /// Parses the header; the rest of `reader` is the row data.
    pub fn from_reader(reader: DataReader<'a>) -> Result<Self> {
        Self::from_reader_impl(reader, None)
    }

    /// Like [`from_reader`](Self::from_reader) but seeds the token-column widths
    /// with `external_rows` — the type-system table row counts a standalone
    /// Portable PDB declares in its `#Pdb` stream. Those tables are not
    /// physically present here, so they add no layout space; they only widen
    /// references to them (e.g. `LocalScope.Method`).
    pub fn from_reader_seeded(reader: DataReader<'a>, external_rows: &TableRows) -> Result<Self> {
        Self::from_reader_impl(reader, Some(external_rows))
    }

    fn from_reader_impl(
        mut reader: DataReader<'a>,
        external_rows: Option<&TableRows>,
    ) -> Result<Self> {
        let header = TablesStreamsHeader::read(&mut reader, external_rows)?;

        let heap_data = reader.remaining_slice();
        // Tables are laid out back to back, so the last one ends where they all do.
        let last = header.table_locations.custom_debug_information;
        let end = last
            .start_offset
            .saturating_add(last.row_size.saturating_mul(last.rows.0 as usize));
        if end > heap_data.len() {
            return Err(HaoError::BadImageFormat(
                "metadata tables run past the end of the tables stream",
            ));
        }

        Ok(Self { header, heap_data })
    }

    pub(crate) fn row_iter<T>(&'a self, location: TableLocation) -> Result<TableRowsIterator<'a, T>>
    where
        TablesStreamReader<'a>: ReadData<T>,
    {
        TableRowsIterator::new(self.heap_data, &self.header, location)
    }

    /// Iterates the Module table's rows. Errors if the table runs past the end of
    /// the stream; each row errors unless the table has exactly one row.
    pub fn modules(&'a self) -> Result<impl Iterator<Item = Result<ModulesTableRow>> + 'a> {
        self.row_iter(self.header.table_locations.module)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::md::streams::tables_stream::coded_tokens::{
        CodedToken, HasCustomDebugInformationToken,
    };

    /// A tables stream: the header for `valid` with these row counts, then `rows`.
    fn stream(valid: TableExistsFlags, counts: &[u32], rows: &[u8]) -> Vec<u8> {
        stream_with_flags(MDStreamFlags::empty(), valid, counts, None, rows)
    }

    /// Like [`stream`], with `heap_flags` and, for `ExtraData`, the extra dword
    /// that follows the row counts.
    fn stream_with_flags(
        heap_flags: MDStreamFlags,
        valid: TableExistsFlags,
        counts: &[u32],
        extra_data: Option<u32>,
        rows: &[u8],
    ) -> Vec<u8> {
        let mut data = vec![0, 0, 0, 0, 2, 0, heap_flags.bits(), 1];
        data.extend_from_slice(&valid.bits().to_le_bytes());
        data.extend_from_slice(&0u64.to_le_bytes());
        for count in counts {
            data.extend_from_slice(&count.to_le_bytes());
        }
        if let Some(extra) = extra_data {
            data.extend_from_slice(&extra.to_le_bytes());
        }
        data.extend_from_slice(rows);
        data
    }

    /// One Module row with small heaps: generation, name, mvid, encid, encbaseid.
    fn module_row(name: u16) -> Vec<u8> {
        [0u16, name, 1, 0, 0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect()
    }

    #[test]
    fn extra_data_dword_follows_the_row_counts() {
        let data = stream_with_flags(
            MDStreamFlags::ExtraData,
            TableExistsFlags::Module,
            &[1],
            Some(0xDEAD_BEEF),
            &module_row(7),
        );
        let tables = TablesStreams::from_reader(DataReader::new(&data)).unwrap();
        assert_eq!(tables.header.table_locations.module.rows.0, 1);
        let modules: Vec<ModulesTableRow> =
            tables.modules().unwrap().collect::<Result<_>>().unwrap();
        assert_eq!(modules[0].name, StringsStreamOffset(7));
    }

    #[test]
    fn unknown_tables_past_the_known_ones_are_ignored() {
        // Bits 0x38 and 0x3F name no table; their counts follow the known ones
        // and their rows take no space hao can see.
        let valid = TableExistsFlags::from_bits_retain(
            TableExistsFlags::Module.bits() | 1 << 0x38 | 1 << 0x3F,
        );
        let data = stream(valid, &[1, 5, 9], &module_row(3));
        let tables = TablesStreams::from_reader(DataReader::new(&data)).unwrap();
        let modules: Vec<ModulesTableRow> =
            tables.modules().unwrap().collect::<Result<_>>().unwrap();
        assert_eq!(modules[0].name, StringsStreamOffset(3));
    }

    #[test]
    fn seeded_width_counts_size_simple_table_indexes() {
        // A standalone PDB's LocalScope.Method points at a MethodDef table that
        // only the `#Pdb` stream counts: 70000 rows make the column 4 bytes.
        let external = TableRows {
            method: metadata::TableRowCount(70_000),
            ..TableRows::default()
        };
        let mut rows = Vec::new();
        rows.extend_from_slice(&69_999u32.to_le_bytes()); // Method
        for index in [0u16, 1, 1] {
            rows.extend_from_slice(&index.to_le_bytes());
        }
        rows.extend_from_slice(&3u32.to_le_bytes()); // StartOffset
        rows.extend_from_slice(&4u32.to_le_bytes()); // Length
        let data = stream(TableExistsFlags::LocalScope, &[1], &rows);
        let tables = TablesStreams::from_reader_seeded(DataReader::new(&data), &external).unwrap();
        let location = tables.header.table_locations.local_scope;
        assert_eq!(location.row_size, 18);
        let read: Vec<LocalScopeTableRow> = tables
            .row_iter(location)
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(read[0].method, MethodTableOffset::new(69_999));
        assert_eq!((read[0].start_offset, read[0].length), (3, 4));
    }

    #[test]
    fn rejects_row_counts_past_the_stream() {
        // Two LocalScope rows claimed, one row of data.
        let data = stream(TableExistsFlags::LocalScope, &[2], &[0; 16]);
        assert!(TablesStreams::from_reader(DataReader::new(&data)).is_err());
        let data = stream(TableExistsFlags::LocalScope, &[u32::MAX], &[0; 16]);
        assert!(TablesStreams::from_reader(DataReader::new(&data)).is_err());
    }

    #[test]
    fn local_scope_rows() {
        // Method, ImportScope, VariableList, ConstantList (2 bytes each), then
        // StartOffset and Length (4 bytes each).
        let mut rows = Vec::new();
        for (method, start, length) in [(1u16, 0u32, 10u32), (2, 4, 6)] {
            for index in [method, 0, 1, 1] {
                rows.extend_from_slice(&index.to_le_bytes());
            }
            rows.extend_from_slice(&start.to_le_bytes());
            rows.extend_from_slice(&length.to_le_bytes());
        }
        let data = stream(TableExistsFlags::LocalScope, &[2], &rows);
        let tables = TablesStreams::from_reader(DataReader::new(&data)).unwrap();
        let location = tables.header.table_locations.local_scope;
        assert_eq!(location.row_size, 16);

        let read: Vec<LocalScopeTableRow> = tables
            .row_iter(location)
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(read.len(), 2);
        assert_eq!(read[1].method, MethodTableOffset::new(2));
        assert_eq!(read[1].variable_list, LocalVariableTableOffset::new(1));
        assert_eq!(read[1].constant_list, LocalConstantTableOffset::new(1));
        assert_eq!((read[1].start_offset, read[1].length), (4, 6));
    }

    /// LocalVariable rows carry real columns (attributes u16, index u16, name
    /// in #Strings), so the row is 6 bytes with small heaps — not the old
    /// zero-byte stub. A following table (LocalConstant, the next table number)
    /// must therefore read at the correct offset: the stub's 0-byte size would
    /// have desynced it. Reading LocalConstant back correctly proves the sizing.
    #[test]
    fn local_variable_row_is_sized_and_does_not_desync_the_next_table() {
        // LocalVariable (0x33) rows, then LocalConstant (0x34) rows, in table order.
        let mut rows = Vec::new();
        for (attributes, index, name) in [(1u16, 0u16, 10u16), (0, 1, 20)] {
            rows.extend_from_slice(&attributes.to_le_bytes());
            rows.extend_from_slice(&index.to_le_bytes());
            rows.extend_from_slice(&name.to_le_bytes());
        }
        // One LocalConstant row: name #Strings=30, signature #Blob=40.
        rows.extend_from_slice(&30u16.to_le_bytes());
        rows.extend_from_slice(&40u16.to_le_bytes());
        let data = stream(
            TableExistsFlags::LocalVariable | TableExistsFlags::LocalConstant,
            &[2, 1],
            &rows,
        );
        let tables = TablesStreams::from_reader(DataReader::new(&data)).unwrap();
        assert_eq!(tables.header.table_locations.local_variable.row_size, 6);
        assert_eq!(tables.header.table_locations.local_constant.row_size, 4);

        let locals: Vec<LocalVariableTableRow> = tables
            .row_iter(tables.header.table_locations.local_variable)
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(locals.len(), 2);
        assert_eq!(
            (locals[0].attributes, locals[0].index, locals[0].name),
            (1, 0, StringsStreamOffset(10))
        );
        assert_eq!(
            (locals[1].attributes, locals[1].index, locals[1].name),
            (0, 1, StringsStreamOffset(20))
        );

        // Reads at the right offset only if LocalVariable consumed its 6 bytes/row.
        let constants: Vec<LocalConstantTableRow> = tables
            .row_iter(tables.header.table_locations.local_constant)
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(constants.len(), 1);
        assert_eq!(constants[0].name, StringsStreamOffset(30));
        assert_eq!(constants[0].signature, BlobStreamOffset(40));
    }

    /// The last two debug tables were zero-byte stubs. StateMachineMethod (0x36)
    /// now carries two MethodDef refs (4 bytes with small tables) and
    /// CustomDebugInformation (0x37, the next table) a HasCustomDebugInformation
    /// coded index + two heap offsets (6 bytes). Reading the CustomDebugInformation
    /// row back correctly proves StateMachineMethod consumed its bytes — the old
    /// 0-byte stub would have desynced it (reading from inside the previous table).
    #[test]
    fn state_machine_and_custom_debug_info_rows_are_sized_without_desync() {
        let mut rows = Vec::new();
        // Two StateMachineMethod rows: (MoveNext, Kickoff) MethodDef RIDs.
        for (move_next, kickoff) in [(1u16, 2u16), (3, 4)] {
            rows.extend_from_slice(&move_next.to_le_bytes());
            rows.extend_from_slice(&kickoff.to_le_bytes());
        }
        // One CustomDebugInformation row: parent = Method RID 2 (coded),
        // kind #GUID=7, value #Blob=9.
        let parent = CodedToken::new(HasCustomDebugInformationToken::Method, 2).encode() as u16;
        rows.extend_from_slice(&parent.to_le_bytes());
        rows.extend_from_slice(&7u16.to_le_bytes());
        rows.extend_from_slice(&9u16.to_le_bytes());

        let data = stream(
            TableExistsFlags::StateMachineMethod | TableExistsFlags::CustomDebugInformation,
            &[2, 1],
            &rows,
        );
        let tables = TablesStreams::from_reader(DataReader::new(&data)).unwrap();
        assert_eq!(
            tables.header.table_locations.state_machine_method.row_size,
            4
        );
        assert_eq!(
            tables
                .header
                .table_locations
                .custom_debug_information
                .row_size,
            6
        );

        let machines: Vec<StateMachineMethodTableRow> = tables
            .row_iter(tables.header.table_locations.state_machine_method)
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(machines.len(), 2);
        assert_eq!(
            (machines[0].move_next_method, machines[0].kickoff_method),
            (MethodTableOffset::new(1), MethodTableOffset::new(2))
        );
        assert_eq!(
            (machines[1].move_next_method, machines[1].kickoff_method),
            (MethodTableOffset::new(3), MethodTableOffset::new(4))
        );

        // Reads at the right offset only if StateMachineMethod consumed 4 bytes/row.
        let infos: Vec<CustomDebugInformationTableRow> = tables
            .row_iter(tables.header.table_locations.custom_debug_information)
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(infos.len(), 1);
        assert_eq!(
            infos[0].parent,
            CodedToken::new(HasCustomDebugInformationToken::Method, 2)
        );
        assert_eq!(infos[0].kind, GuidStreamOffset(7));
        assert_eq!(infos[0].value, BlobStreamOffset(9));
    }
}
