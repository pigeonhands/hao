//! Which tables a tables stream has, how many rows each has, and where each
//! one's rows are.

use super::coded_tokens::CodedTokenSizes;
use super::{schema::for_each_metadata_table, tables::*, TableLocation, ValueSize};
use crate::dotnet::md::calculator::{SizeCalculator, TablePositionCalculator};
use crate::dotnet::md::streams::Version;
use crate::dotnet::md::MDStreamFlags;
use crate::io::ReadData;
use crate::{
    error::{HaoError, Result},
    io::DataReader,
};
use bitflags::bitflags;

/// Builds the per-table types from `for_each_metadata_table!`: one flag, count
/// and location field per table.
macro_rules! table_set_types {
    ($(
        $number:literal $variant:ident $flag:ident $field:ident $row:ident $index:ident
            [$($writer:tt)*] $doc:literal
    ),* $(,)?) => {
        bitflags! {
            /// One bit per table, in table number order: the tables stream header's
            /// `Valid` (which tables are present) and `Sorted` (which are sorted) masks
            /// (ECMA-335 §II.24.2.6).
            #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
            #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
            pub struct TableExistsFlags: u64 {
                $(#[doc = $doc] const $flag = 1 << $number;)*
            }
        }

        /// Row count of every table, read from the tables stream header. Absent
        /// tables have 0 rows.
        #[derive(Debug, Clone, Default)]
        pub struct TableRows {
            $(#[doc = concat!("Rows in ", $doc)] pub $field: TableRowCount,)*
        }

        impl TableRows {
            /// Picks each table's count out of `counts`, indexed by table number.
            fn from_table_counts(counts: &[u32; 64]) -> Self {
                Self { $($field: TableRowCount(counts[$number]),)* }
            }

            /// Copies each of `other`'s nonzero row counts over this one's. Used to
            /// seed a standalone Portable PDB's width counts with the referenced
            /// type-system table row counts from its `#Pdb` stream, which the debug
            /// `#~` header does not carry.
            pub fn overlay(&mut self, other: &TableRows) {
                $(if other.$field.0 != 0 { self.$field = other.$field; })*
            }
        }

        /// Where every table's rows are in the tables stream, computed from the row
        /// counts and column widths.
        #[derive(Debug, Clone)]
        pub struct TableLocations {
            $(#[doc = $doc] pub $field: TableLocation,)*
        }

        impl TableLocations {
            /// Lays the tables out back to back in table order, sizing each row from the
            /// row counts, coded index widths, heap index flags and schema version.
            /// `rows` gives each table's physical row count (how much space it occupies
            /// in this stream); `width_rows` gives the counts that size references *to*
            /// each table (how wide a token column is). They differ only for a
            /// standalone Portable PDB, whose debug tables reference type-system tables
            /// (e.g. `LocalScope.Method` → MethodDef) that aren't physically present:
            /// those tables have 0 physical rows here but a nonzero width count seeded
            /// from the `#Pdb` stream. For ordinary metadata the caller passes the same
            /// `TableRows` for both.
            pub fn from_metadata(
                rows: &TableRows,
                width_rows: &TableRows,
                coded_tokens_sizes: &CodedTokenSizes,
                flags: MDStreamFlags,
                version: Version,
            ) -> Self {
                let size_calculator = SizeCalculator {
                    coded_tokens_sizes,
                    flags,
                    rows: width_rows,
                    version,
                };
                let mut calc = TablePositionCalculator::new(&size_calculator);
                Self { $($field: calc.calculate_location::<$row>(rows.$field),)* }
            }
        }
    };
}
for_each_metadata_table!(table_set_types);

/// Number of rows in a table. It decides whether indexes into that table are
/// 2 or 4 bytes wide.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash, Default)]
pub struct TableRowCount(pub u32);

impl TableRowCount {
    /// Whether indexes into the table take 4 bytes: it has more than 65535 rows.
    pub fn is_large(&self) -> bool {
        self.0 > u16::MAX as u32
    }

    /// Width of a simple index into the table (not the size of a row).
    pub fn row_size(&self) -> ValueSize {
        if self.is_large() {
            ValueSize::Big
        } else {
            ValueSize::Small
        }
    }
}

impl PartialEq<usize> for TableRowCount {
    fn eq(&self, other: &usize) -> bool {
        self.0 as usize == *other
    }
}

impl TableRows {
    /// Reads the row counts that follow the header: one `u32` for each table set in
    /// `valid_rows`, in table order.
    ///
    /// A bit past the last known table (0x38 and up) is tolerated, as the
    /// runtime does: its count is read and dropped, and since those tables come
    /// after every known one they move no known table. An unknown table between
    /// known ones (0x2D–0x2F) is accepted only when it has no rows, since hao
    /// can't size rows it doesn't know and they would shift every later table.
    pub fn from_reader(reader: &mut DataReader, valid_rows: TableExistsFlags) -> Result<Self> {
        let mut counts = [0u32; 64];
        for (table_number, count) in counts.iter_mut().enumerate() {
            if valid_rows.bits() & (1u64 << table_number) != 0 {
                *count = reader.read()?;
            }
        }

        let last_known_table = TableExistsFlags::CustomDebugInformation
            .bits()
            .trailing_zeros();
        let unknown_with_rows = (0..=last_known_table as usize).any(|table_number| {
            counts[table_number] != 0
                && TableExistsFlags::all().bits() & (1u64 << table_number) == 0
        });
        if unknown_with_rows {
            return Err(HaoError::BadImageFormat(
                "tables stream has rows in a table hao doesn't know",
            ));
        }

        Ok(Self::from_table_counts(&counts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_bits_are_table_numbers() {
        // ECMA-335 §II.22 and the Portable PDB spec number the tables.
        let numbers = [
            (TableExistsFlags::Module, 0x00),
            (TableExistsFlags::TypeDef, 0x02),
            (TableExistsFlags::Field, 0x04),
            (TableExistsFlags::Method, 0x06),
            (TableExistsFlags::Param, 0x08),
            (TableExistsFlags::CustomAttribute, 0x0C),
            (TableExistsFlags::StandAloneSig, 0x11),
            (TableExistsFlags::Property, 0x17),
            (TableExistsFlags::FieldRva, 0x1D),
            (TableExistsFlags::Assembly, 0x20),
            (TableExistsFlags::AssemblyRef, 0x23),
            (TableExistsFlags::ManifestResource, 0x28),
            (TableExistsFlags::GenericParamConstraint, 0x2C),
            (TableExistsFlags::Document, 0x30),
            (TableExistsFlags::MethodDebugInformation, 0x31),
            (TableExistsFlags::LocalScope, 0x32),
            (TableExistsFlags::LocalVariable, 0x33),
            (TableExistsFlags::LocalConstant, 0x34),
            (TableExistsFlags::ImportScope, 0x35),
            (TableExistsFlags::StateMachineMethod, 0x36),
            (TableExistsFlags::CustomDebugInformation, 0x37),
        ];
        for (flag, number) in numbers {
            assert_eq!(flag.bits(), 1 << number, "{flag:?}");
        }
    }

    fn counts(counts: &[u32]) -> Vec<u8> {
        counts.iter().flat_map(|c| c.to_le_bytes()).collect()
    }

    #[test]
    fn row_counts_in_table_order() {
        // Module (bit 0) and Document (bit 0x30).
        let valid = TableExistsFlags::from_bits_retain(1 | 1 << 0x30);
        let data = counts(&[1, 5]);
        let rows = TableRows::from_reader(&mut DataReader::new(&data), valid).unwrap();
        assert_eq!(rows.module, 1);
        assert_eq!(rows.document, 5);
        assert_eq!(rows.local_variable, 0);
    }

    #[test]
    fn unknown_table_between_known_ones_needs_zero_rows() {
        // Bit 0x2D names no table; rows there would shift every later table.
        let valid = TableExistsFlags::from_bits_retain(1 | 1 << 0x2D | 1 << 0x30);
        let data = counts(&[1, 7, 5]);
        assert!(TableRows::from_reader(&mut DataReader::new(&data), valid).is_err());

        let data = counts(&[1, 0, 5]);
        let rows = TableRows::from_reader(&mut DataReader::new(&data), valid).unwrap();
        assert_eq!(rows.document, 5);
    }

    #[test]
    fn unknown_tables_after_the_known_ones_are_skipped() {
        let valid = TableExistsFlags::from_bits_retain(1 | 1 << 0x30 | 1 << 0x38 | 1 << 0x3F);
        let data = counts(&[1, 5, 9, 11, 0xAA]);
        let mut reader = DataReader::new(&data);
        let rows = TableRows::from_reader(&mut reader, valid).unwrap();
        assert_eq!((rows.module.0, rows.document.0), (1, 5));
        // Every set bit's count was consumed.
        assert_eq!(reader.remaining(), 4);
    }
}
