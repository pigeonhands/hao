use crate::{
    dotnet::signature::decode_compressed_u32,
    error::{HaoError, Result},
    io::DataReader,
};

/// The `#Blob` heap (ECMA-335 §II.24.2.4): length-prefixed binary values such
/// as signatures, constants and custom attribute arguments.
#[derive(Debug, Clone)]
pub struct BlobStream<'a> {
    /// The heap's bytes.
    pub heap_data: &'a [u8],
}

impl<'a> BlobStream<'a> {
    /// Uses the rest of `reader` as the heap.
    pub fn from_reader(reader: DataReader<'a>) -> Result<Self> {
        Ok(Self {
            heap_data: reader.remaining_slice(),
        })
    }

    /// Reads the length prefixed blob at `offset`.
    pub fn read_blob(&self, offset: u32) -> Result<&'a [u8]> {
        read_length_prefixed(self.heap_data, offset, "#Blob")
    }
}

/// The `#US` heap (ECMA-335 §II.24.2.4): length-prefixed UTF-16 string literals,
/// loaded by `ldstr`.
#[derive(Debug, Clone)]
pub struct UserStringsStream<'a> {
    /// The heap's bytes.
    pub heap_data: &'a [u8],
}

impl<'a> UserStringsStream<'a> {
    /// Uses the rest of `reader` as the heap.
    pub fn from_reader(reader: DataReader<'a>) -> Result<Self> {
        Ok(Self {
            heap_data: reader.remaining_slice(),
        })
    }

    /// Reads the string at `offset`, the low 24 bits of an `ldstr` token. Invalid
    /// UTF-16 is replaced with U+FFFD; use [`read_utf16`](Self::read_utf16) to
    /// keep it.
    pub fn read_string(&self, offset: u32) -> Result<String> {
        Ok(String::from_utf16_lossy(&self.read_utf16(offset)?))
    }

    /// Reads the string at `offset` as its raw UTF-16 code units, without
    /// validating them (a literal may hold an unpaired surrogate). The trailing
    /// flag byte is not included.
    pub fn read_utf16(&self, offset: u32) -> Result<Vec<u16>> {
        let data = read_length_prefixed(self.heap_data, offset, "#US")?;
        Ok(data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect())
    }
}

fn read_length_prefixed<'a>(heap: &'a [u8], offset: u32, name: &'static str) -> Result<&'a [u8]> {
    let offset = offset as usize;
    let data = heap
        .get(offset..)
        .ok_or(HaoError::InvalidStreamIndex(name, offset))?;
    let (len, header) =
        decode_compressed_u32(data).ok_or(HaoError::InvalidStreamIndex(name, offset))?;
    data.get(header..header + len as usize)
        .ok_or(HaoError::InvalidStreamIndex(name, offset))
}
