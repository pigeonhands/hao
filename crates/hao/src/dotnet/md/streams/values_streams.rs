use crate::{
    error::{HaoError, Result},
    io::DataReader,
};

/// The `#Strings` heap (ECMA-335 §II.24.2.3): null-terminated UTF-8 names of
/// types, members, namespaces and so on.
#[derive(Debug, Clone)]
pub struct StringsStream<'a> {
    /// The heap's bytes.
    pub heap_data: &'a [u8],
}

impl<'a> StringsStream<'a> {
    /// Uses the rest of `reader` as the heap.
    pub fn from_reader(reader: DataReader<'a>) -> Result<Self> {
        Ok(Self {
            heap_data: reader.remaining_slice(),
        })
    }

    /// Reads the string at byte `offset`. Errors if it is out of range, not
    /// null-terminated, or not UTF-8.
    pub fn read_string(&self, offset: u32) -> Result<&str> {
        let offset = offset as usize;

        if offset > self.heap_data.len() {
            return Err(HaoError::InvalidStreamIndex("#Strings", offset));
        }

        let slice = &self.heap_data[offset..];
        let terminator = slice
            .iter()
            .position(|c| *c == 0)
            .ok_or(HaoError::InvalidStreamIndex("#Strings", offset))?;

        std::str::from_utf8(&slice[..terminator])
            .map_err(|_| HaoError::InvalidUTF8String(offset, Vec::from(&slice[..terminator])))
    }
}

/// The `#GUID` heap (ECMA-335 §II.24.2.5): 16-byte GUIDs, indexed from 1.
#[derive(Debug, Clone)]
pub struct GuidStream<'a> {
    /// The heap's bytes.
    pub heap_data: &'a [u8],
}

impl<'a> GuidStream<'a> {
    /// Uses the rest of `reader` as the heap.
    pub fn from_reader(reader: DataReader<'a>) -> Result<Self> {
        Ok(Self {
            heap_data: reader.remaining_slice(),
        })
    }

    /// Reads the GUID at 1-based index `offset`; 0 gives the nil GUID.
    pub fn read_guid(&self, offset: u32) -> Result<uuid::Uuid> {
        const GUID_SIZE: usize = 16;

        if offset == 0 {
            return Ok(uuid::Uuid::nil());
        }

        let position = (offset - 1) as usize * GUID_SIZE;

        if position > self.heap_data.len() {
            return Err(HaoError::InvalidStreamIndex("#Guid", position));
        }

        uuid::Uuid::from_slice(&self.heap_data[position..])
            .map_err(|_| HaoError::InvalidStreamIndex("#GUID", position))
    }
}
