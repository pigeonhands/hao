use std::{fmt::Debug, marker::PhantomData};

use super::{TableLocation, TablesStreamsHeader};
use crate::{
    error::{HaoError, Result},
    io::{DataReader, ReadData},
};

/// Reads rows and columns of the tables stream, sizing each column from the
/// header.
pub struct TablesStreamReader<'a> {
    /// Cursor over the row data.
    pub reader: DataReader<'a>,
    /// The header that decides each column's width.
    pub header: &'a TablesStreamsHeader,
}

impl<'a> TablesStreamReader<'a> {
    /// Reads `tables_stream_data`, with column widths from `header`.
    pub fn new(tables_stream_data: &'a [u8], header: &'a TablesStreamsHeader) -> Self {
        Self {
            reader: DataReader::new(tables_stream_data),
            header,
        }
    }

    /// Reads a row index into the table at `target_table_size`: 2 bytes, or 4 if
    /// it has more than 65535 rows.
    pub fn read_table_offset(&mut self, target_table_size: TableLocation) -> Result<u32> {
        if target_table_size.rows.is_large() {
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
            .ok_or(HaoError::InvalidStreamIndex("#~", usize::MAX))?;
        let end = location
            .start_offset
            .checked_add(length)
            .ok_or(HaoError::InvalidStreamIndex("#~", usize::MAX))?;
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
}
