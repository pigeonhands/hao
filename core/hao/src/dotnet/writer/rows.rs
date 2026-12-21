//! The writer's row store: one `Vec` of rows per table hao writes, with the
//! per-table plumbing over it, all generated from the table list.

use std::collections::HashMap;

use super::edit::{apply_order, MetadataEdit};
use super::tables::{RowWriter, ValidateCx, ValidateRow, WriteRow};
use crate::dotnet::md::streams::tables_stream::{
    for_each_metadata_table,
    metadata::{TableRowCount, TableRows},
    split_metadata_tables, *,
};
use crate::error::Result;

macro_rules! row_store {
    (
        written: [$(
            ($number:literal $variant:ident $field:ident $row:ident
                $rows_fn:ident $rows_mut_fn:ident $doc:literal)
        )*]
        read_only: [$(($read_only:ident))*]
    ) => {
        /// The assembled rows of every table hao writes, in table-number order.
        #[derive(Default)]
        pub(super) struct Rows {
            $(pub(super) $field: Vec<$row>,)*
        }

        impl Rows {
            pub(super) fn table_len(&self, table: MetadataTable) -> usize {
                match table {
                    $(MetadataTable::$variant => self.$field.len(),)*
                    $(MetadataTable::$read_only)|* => 0,
                }
            }

            /// Clones the last row of `table` and appends the copy. Returns the
            /// new row count, or `None` when the table is empty.
            pub(super) fn duplicate_last(&mut self, table: MetadataTable) -> Option<usize> {
                match table {
                    $(MetadataTable::$variant => {
                        let row = self.$field.last()?.clone();
                        self.$field.push(row);
                        Some(self.$field.len())
                    })*
                    $(MetadataTable::$read_only)|* => None,
                }
            }

            /// Reorders `table` so its new row `i` is the old row `order[i]`,
            /// then renumbers every column that indexes `table` so references
            /// still reach the same rows.
            pub(super) fn permute(&mut self, table: MetadataTable, order: &[usize]) {
                match table {
                    $(MetadataTable::$variant => apply_order(&mut self.$field, order),)*
                    $(MetadataTable::$read_only)|* => debug_assert!(order.is_empty()),
                }
                self.renumber_referrers(table, order);
            }

            /// Runs every row of every table through its per-column structural
            /// checks (see [`MetadataEdit::validate`]).
            pub(super) fn validate_columns(&self, cx: &ValidateCx) -> Result<()> {
                $(
                    for row in &self.$field {
                        row.validate_row(cx)?;
                    }
                )*
                Ok(())
            }

            /// The real row count of every table.
            pub(super) fn table_rows(&self) -> TableRows {
                TableRows {
                    $($field: TableRowCount(self.$field.len() as u32),)*
                    ..TableRows::default()
                }
            }

            /// The `Valid` mask and the row counts the header advertises. A
            /// count in `row_count_overrides` (keyed by table number) replaces
            /// the real one (an oversized or mismatched count trick).
            pub(super) fn advertised_counts(
                &self,
                row_count_overrides: &HashMap<u8, u32>,
            ) -> (u64, Vec<u32>) {
                let mut valid = 0u64;
                let mut counts = Vec::new();
                $({
                    let actual = self.$field.len() as u32;
                    let advertised = row_count_overrides
                        .get(&$number)
                        .copied()
                        .unwrap_or(actual);
                    if actual != 0 || advertised != 0 {
                        valid |= 1 << $number;
                        counts.push(advertised);
                    }
                })*
                (valid, counts)
            }

            /// Writes the rows of every table to `w`, in table order.
            pub(super) fn write_rows(&self, w: &mut RowWriter) {
                $(
                    for row in &self.$field {
                        row.write_row(w);
                    }
                )*
            }

            /// How many bytes [`write_rows`](Self::write_rows) appends. The
            /// rows of one table all encode to one size, so it is measured by
            /// writing a single row of each to the scratch writer `w`.
            pub(super) fn encoded_len(&self, w: &mut RowWriter) -> usize {
                let mut total = 0;
                $(
                    if let Some(row) = self.$field.first() {
                        w.buf.clear();
                        row.write_row(w);
                        total += w.buf.len() * self.$field.len();
                    }
                )*
                total
            }
        }

        impl MetadataEdit<'_> {
            $(
                #[doc = concat!(
                    "The assembled `", stringify!($variant),
                    "` table rows, read-only."
                )]
                pub fn $rows_fn(&self) -> &[$row] {
                    &self.rows.$field
                }

                #[doc = concat!(
                    "The assembled `", stringify!($variant),
                    "` table rows as a mutable `Vec`, for arbitrary push/pop/edit."
                )]
                ///
                /// This is the raw row store: edits are written verbatim with no
                /// re-validation or fix-up. Heap offsets and coded tokens you
                /// write must be valid, and if you add or reorder rows in a
                /// sorted table either restore its order with
                /// [`sort_table`](Self::sort_table) or clear its sort bit with
                /// [`set_sorted(table, false)`](Self::set_sorted). Call
                /// [`validate`](Self::validate) to catch accidental corruption.
                pub fn $rows_mut_fn(&mut self) -> &mut Vec<$row> {
                    &mut self.rows.$field
                }
            )*
        }
    };
}
for_each_metadata_table!(split_metadata_tables @split row_store [] []);
