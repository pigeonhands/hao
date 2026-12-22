use std::{fmt::Debug, marker::PhantomData};

use super::{metadata::TableRowCount, TableLocation, TablesStreamsHeader};
use crate::{
    error::{HaoError, Result},
    io::{DataReader, ReadData},
};

/// A table whose rows don't fit in the tables stream.
const TABLE_PAST_STREAM_END: HaoError =
    HaoError::BadImageFormat("a metadata table runs past the end of the tables stream");

/// Reads rows and columns of the tables stream, sizing each column from the
/// header.
pub struct TablesStreamReader<'a> {
    /// Cursor over the row data.
    pub reader: DataReader<'a>,
    /// The header that decides each column's width.
    pub header: &'a TablesStreamsHeader,
}

impl std::fmt::Debug for TablesStreamReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TablesStreamReader")
            .field("version", &self.header.version)
            .field("flags", &self.header.flags)
            .finish_non_exhaustive()
    }
}

impl<'a> TablesStreamReader<'a> {
    /// Reads `tables_stream_data`, with column widths from `header`.
    pub fn new(tables_stream_data: &'a [u8], header: &'a TablesStreamsHeader) -> Self {
        Self {
            reader: DataReader::new(tables_stream_data),
            header,
        }
    }

    /// Reads a row index into a table with `target_table_rows` rows: 2 bytes, or
    /// 4 if it has more than 65535 rows. Pass the header's
    /// [`width_rows`](TablesStreamsHeader::width_rows) count, not the physical
    /// one, so a standalone PDB's references into absent tables are sized right.
    pub fn read_table_offset(&mut self, target_table_rows: TableRowCount) -> Result<u32> {
        if target_table_rows.is_large() {
            self.read()
        } else {
            let small_val: u16 = self.read()?;
            Ok(small_val as u32)
        }
    }

    /// Reads all `table_location.rows` rows of a table from the current position.
    pub fn read_rows<T: Debug>(&mut self, table_location: TableLocation) -> Result<Vec<T>>
    where
        Self: ReadData<T>,
    {
        let row_count = table_location.rows.0 as usize;
        let mut data = Vec::with_capacity(row_count);
        for _ in 0..row_count {
            data.push(self.read()?);
        }
        Ok(data)
    }
}

impl<'a, T> ReadData<T> for TablesStreamReader<'a>
where
    DataReader<'a>: ReadData<T>,
{
    fn read(&mut self) -> Result<T> {
        self.reader.read()
    }
}

/// Iterates a table's rows, reading each one as it is reached.
pub struct TableRowsIterator<'a, T>
where
    TablesStreamReader<'a>: ReadData<T>,
{
    reader: TablesStreamReader<'a>,
    index: usize,
    rows: usize,
    _marker: PhantomData<T>,
}

impl<'a, T> TableRowsIterator<'a, T>
where
    TablesStreamReader<'a>: ReadData<T>,
{
    /// Iterates the table at `location` in `heap_data`, the tables stream's row
    /// data. Errors if the table runs past the end of the data.
    pub fn new(
        heap_data: &'a [u8],
        header: &'a TablesStreamsHeader,
        location: TableLocation,
    ) -> Result<Self> {
        // Checked throughout: `start_offset` may have saturated to `usize::MAX` in the
        // calculator on a corrupt header, so `rows * row_size` and `start + length`
        // must not overflow (debug panic / release wrap) — a corrupt layout errors.
        let length = (location.rows.0 as usize)
            .checked_mul(location.row_size)
            .ok_or(TABLE_PAST_STREAM_END)?;
        let end = location
            .start_offset
            .checked_add(length)
            .ok_or(TABLE_PAST_STREAM_END)?;
        let slice = heap_data
            .get(location.start_offset..end)
            .ok_or(HaoError::InvalidStreamIndex("#~", end))?;

        Ok(Self {
            reader: TablesStreamReader::new(slice, header),
            index: 0,
            rows: location.rows.0 as usize,
            _marker: PhantomData,
        })
    }
}

impl<'a, T> Iterator for TableRowsIterator<'a, T>
where
    TablesStreamReader<'a>: ReadData<T>,
{
    type Item = Result<T>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.rows {
            return None;
        }
        self.index += 1;
        Some(self.reader.read())
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.rows - self.index;
        (remaining, Some(remaining))
    }
}

impl<'a, T> ExactSizeIterator for TableRowsIterator<'a, T> where TablesStreamReader<'a>: ReadData<T> {}

#[cfg(test)]
mod tests {
    use super::super::metadata::TableRowCount;
    use super::*;
    use crate::io::DataReader;

    /// A `#~` header with no valid tables: 4-byte reserved, version/flags/log2rid
    /// (4 bytes), then empty valid and sorted masks (8 bytes each). The header is
    /// not consulted when reading primitive rows, so the empty layout is enough.
    fn empty_header() -> TablesStreamsHeader {
        let bytes = [0u8; 24];
        DataReader::new(&bytes)
            .read()
            .expect("minimal header parses")
    }

    #[test]
    fn row_iterator_reports_exact_remaining_len() {
        let header = empty_header();
        // Four `u16` rows, little-endian: 1, 2, 3, 4.
        let data: [u8; 8] = [1, 0, 2, 0, 3, 0, 4, 0];
        let location = TableLocation {
            start_offset: 0,
            rows: TableRowCount(4),
            row_size: 2,
        };
        let mut it = TableRowsIterator::<u16>::new(&data, &header, location).unwrap();
        assert_eq!(it.len(), 4);
        assert_eq!(it.size_hint(), (4, Some(4)));
        assert_eq!(it.next().unwrap().unwrap(), 1);
        assert_eq!(it.len(), 3);
        assert_eq!(it.size_hint(), (3, Some(3)));
        let rest: Vec<u16> = it.map(Result::unwrap).collect();
        assert_eq!(rest, vec![2, 3, 4]);
    }
}
