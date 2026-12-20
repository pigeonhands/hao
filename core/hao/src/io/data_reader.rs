use std::{convert::TryInto, ops::Range};

use crate::error::{HaoError, Result};

/// Reads a `T` from the current position and advances past it.
///
/// Implemented by [`DataReader`] for little-endian `u8`/`u16`/`u32`/`u64`, byte
/// arrays `[u8; N]`, and every [`Readable`] type, so values can be read with
/// type inference:
///
/// ```
/// use hao::io::{DataReader, ReadData};
///
/// let mut reader = DataReader::new(&[0x34, 0x12, 0xff]);
/// let word: u16 = reader.read().unwrap();
/// assert_eq!(word, 0x1234);
/// assert_eq!(reader.remaining(), 1);
/// ```
pub trait ReadData<T> {
    /// Reads the next value, or fails with
    /// [`NotEnoughDataLeft`](HaoError::NotEnoughDataLeft) at the end of the buffer.
    fn read(&mut self) -> Result<T>;
}

/// A type that knows how to parse itself from a [`DataReader`].
///
/// Implemented by the metadata headers and table rows; implementing it also gives
/// [`DataReader`] a [`ReadData`] impl for the type.
pub trait Readable: Sized {
    /// Parses one value starting at the reader's position.
    fn from_reader(reader: &mut DataReader) -> Result<Self>;
}

impl<'a, T> ReadData<T> for DataReader<'a>
where
    T: Readable,
{
    #[inline(always)]
    fn read(&mut self) -> Result<T> {
        T::from_reader(self)
    }
}

/// A forward-only cursor over a byte slice, used to parse PE and metadata
/// structures. Reads are bounds-checked and return
/// [`NotEnoughDataLeft`](HaoError::NotEnoughDataLeft) instead of panicking.
#[derive(Debug, Clone)]
pub struct DataReader<'a> {
    buffer: &'a [u8],
    index: usize,
}

impl<'a> DataReader<'a> {
    /// Starts reading at the beginning of `buffer`.
    pub fn new(buffer: &'a [u8]) -> Self {
        Self { buffer, index: 0 }
    }

    /// Bytes read so far, i.e. the offset of the next read.
    pub fn position(&self) -> usize {
        self.index
    }

    /// Bytes left to read.
    pub fn remaining(&self) -> usize {
        self.buffer.len() - self.position()
    }

    /// Skips `amount` bytes.
    #[inline(always)]
    pub fn offset(&mut self, amount: usize) -> Result<()> {
        self.view_slice(amount)?;
        self.index += amount;
        Ok(())
    }

    /// Borrows `range` of the whole buffer (absolute, not relative to the
    /// position) without moving. Errors if it runs past the end or starts
    /// after it ends.
    #[inline]
    pub fn view_range(&self, range: Range<usize>) -> Result<&'a [u8]> {
        if self.buffer.len() < range.end {
            return Err(HaoError::NotEnoughDataLeft(range.end - self.buffer.len()));
        }
        self.buffer.get(range).ok_or(HaoError::NotEnoughDataLeft(0))
    }

    /// Borrows the next `len` bytes without moving.
    #[inline]
    pub fn view_slice(&self, len: usize) -> Result<&'a [u8]> {
        if self.remaining() < len {
            return Err(HaoError::NotEnoughDataLeft(len - self.remaining()));
        }
        Ok(&self.buffer[self.index..self.index + len])
    }

    /// Borrows the next `len` bytes and moves past them.
    #[inline(always)]
    pub fn read_slice(&mut self, len: usize) -> Result<&'a [u8]> {
        let s = self.view_slice(len)?;
        self.index += s.len();
        Ok(s)
    }

    /// Borrows everything from the position to the end, without moving.
    #[inline(always)]
    pub fn remaining_slice(&self) -> &'a [u8] {
        &self.buffer[self.index..]
    }
}

impl ReadData<()> for DataReader<'_> {
    fn read(&mut self) -> Result<()> {
        Ok(())
    }
}

macro_rules! impl_read_data {
    ($($t:ty),+) => {
        $(
            impl ReadData<$t> for DataReader<'_> {
                #[inline(always)]
                fn read(&mut self) -> Result<$t> {
                    let data = self.read();
                    data.map(<$t>::from_le_bytes)
                }
            }
         )*
    };
}

impl_read_data! {
    u16,
    u32,
    u64
}

impl ReadData<u8> for DataReader<'_> {
    #[inline(always)]
    fn read(&mut self) -> Result<u8> {
        if self.buffer.len() <= self.index {
            return Err(HaoError::NotEnoughDataLeft(1));
        }
        let b = self.buffer[self.index];
        self.index += 1;
        Ok(b)
    }
}

impl<const N: usize> ReadData<[u8; N]> for DataReader<'_> {
    #[inline(always)]
    fn read(&mut self) -> Result<[u8; N]> {
        self.read_slice(N)?
            .try_into()
            .map_err(|_| HaoError::NotEnoughDataLeft(N))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_lengths_are_errors_not_overflows() {
        let mut reader = DataReader::new(&[1, 2, 3, 4]);
        let _: u8 = reader.read().unwrap();
        assert!(reader.offset(usize::MAX).is_err());
        assert!(reader.view_slice(usize::MAX).is_err());
        assert!(reader.read_slice(usize::MAX).is_err());
        assert_eq!(reader.position(), 1);
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)]
    fn reversed_view_range_is_an_error() {
        let reader = DataReader::new(&[1, 2, 3, 4]);
        assert!(reader.view_range(3..1).is_err());
        assert_eq!(reader.view_range(1..3).unwrap(), &[2, 3]);
    }
}
