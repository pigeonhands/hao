//! [`TableIndex`]: a row index column into one table, typed by that table's
//! row type, and its `<Table>TableOffset` aliases.

use std::{cmp::Ordering, fmt, hash, marker::PhantomData};

use super::{
    for_each_metadata_table, metadata::TableRows, tables::*, MetadataTableRow, TableOffsetSize,
    TablesStreamReader, ValueSize,
};
use crate::{error::Result, io::ReadData};

/// A 1-based row index into the table `T` is a row of; 0 means none. It is 2
/// bytes wide, or 4 when that table has more than 65535 rows.
///
/// Each table has an alias, e.g. [`TypeDefTableOffset`] is
/// `TableIndex<TypeDefTableRow>`.
///
/// ```
/// use hao::dotnet::{MetadataTable, TypeDefTableOffset};
///
/// let index = TypeDefTableOffset::new(5);
/// assert_eq!(index.0, 5);
/// assert_eq!(index.table(), MetadataTable::TypeDef);
/// ```
#[repr(transparent)]
pub struct TableIndex<T: MetadataTableRow>(pub u32, PhantomData<fn() -> T>);

impl<T: MetadataTableRow> TableIndex<T> {
    /// The index of row `rid` (1-based; 0 for none).
    pub const fn new(rid: u32) -> Self {
        Self(rid, PhantomData)
    }

    /// The table this indexes into.
    pub const fn table(self) -> super::MetadataTable {
        T::TABLE
    }
}

impl<T: MetadataTableRow> Clone for TableIndex<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: MetadataTableRow> Copy for TableIndex<T> {}

impl<T: MetadataTableRow> PartialEq for TableIndex<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<T: MetadataTableRow> Eq for TableIndex<T> {}

impl<T: MetadataTableRow> PartialOrd for TableIndex<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T: MetadataTableRow> Ord for TableIndex<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.cmp(&other.0)
    }
}

impl<T: MetadataTableRow> hash::Hash for TableIndex<T> {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl<'a, T: MetadataTableRow> ReadData<TableIndex<T>> for TablesStreamReader<'a> {
    fn read(&mut self) -> Result<TableIndex<T>> {
        self.read_table_offset(T::rows(&self.header.width_rows))
            .map(TableIndex::new)
    }
}

impl<T: MetadataTableRow> TableOffsetSize for TableIndex<T> {
    fn table_offset_size(rows: &TableRows) -> ValueSize {
        T::rows(rows).row_size()
    }
}

macro_rules! table_index_aliases {
    ($(
        $number:literal $variant:ident $flag:ident $field:ident $row:ident $index:ident
            [$($writer:tt)*] $doc:literal
    ),* $(,)?) => {$(
        #[doc = concat!(
            "A 1-based row index into the [`", stringify!($row), "`] table; 0 means none. ", $doc
        )]
        pub type $index = TableIndex<$row>;

        impl fmt::Debug for TableIndex<$row> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_tuple(stringify!($index)).field(&self.0).finish()
            }
        }
    )*};
}
for_each_metadata_table!(table_index_aliases);
