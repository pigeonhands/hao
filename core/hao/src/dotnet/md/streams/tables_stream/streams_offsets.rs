use super::{TableRows, TablesStreamReader, ValueSize};
use crate::{dotnet::md::MDStreamFlags, error::Result, io::ReadData};

/// An index column into one table, whose width depends on that table's row
/// count.
pub trait TableOffsetSize {
    /// 2 or 4 bytes, given every table's row count.
    fn table_offset_size(rows: &TableRows) -> ValueSize;
}

/// An offset column into a heap, whose width depends on the tables stream's
/// heap size flags.
pub trait StreamsOffsetSize {
    /// 2 or 4 bytes, given the heap size flags.
    fn streams_offset_size(rows: MDStreamFlags) -> ValueSize;
}

/// Byte offset of a name in the `#Strings` heap. Read it with
/// [`StringsStream::read_string`](crate::dotnet::md::streams::StringsStream::read_string).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct StringsStreamOffset(pub u32);

impl StreamsOffsetSize for StringsStreamOffset {
    fn streams_offset_size(flags: MDStreamFlags) -> ValueSize {
        if flags.contains(MDStreamFlags::BigStrings) {
            ValueSize::Big
        } else {
            ValueSize::Small
        }
    }
}

impl<'a> ReadData<StringsStreamOffset> for TablesStreamReader<'a> {
    fn read(&mut self) -> Result<StringsStreamOffset> {
        if StringsStreamOffset::streams_offset_size(self.header.flags) == ValueSize::Big {
            Ok(StringsStreamOffset(self.read()?))
        } else {
            let small_str: u16 = self.read()?;
            Ok(StringsStreamOffset(small_str as u32))
        }
    }
}

/// Byte offset of a value in the `#Blob` heap; 0 is the empty blob. Read it
/// with [`BlobStream::read_blob`](crate::dotnet::md::streams::BlobStream::read_blob).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct BlobStreamOffset(pub u32);

impl StreamsOffsetSize for BlobStreamOffset {
    fn streams_offset_size(flags: MDStreamFlags) -> ValueSize {
        if flags.contains(MDStreamFlags::BigBlob) {
            ValueSize::Big
        } else {
            ValueSize::Small
        }
    }
}

impl<'a> ReadData<BlobStreamOffset> for TablesStreamReader<'a> {
    fn read(&mut self) -> Result<BlobStreamOffset> {
        if BlobStreamOffset::streams_offset_size(self.header.flags) == ValueSize::Big {
            Ok(BlobStreamOffset(self.read()?))
        } else {
            let small_str: u16 = self.read()?;
            Ok(BlobStreamOffset(small_str as u32))
        }
    }
}

/// A [`BlobStreamOffset`] typed separately for TypeSpec signatures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct BlobStreamOffsetTypeSpec(pub u32);

impl StreamsOffsetSize for BlobStreamOffsetTypeSpec {
    fn streams_offset_size(flags: MDStreamFlags) -> ValueSize {
        if flags.contains(MDStreamFlags::BigBlob) {
            ValueSize::Big
        } else {
            ValueSize::Small
        }
    }
}

impl<'a> ReadData<BlobStreamOffsetTypeSpec> for TablesStreamReader<'a> {
    fn read(&mut self) -> Result<BlobStreamOffsetTypeSpec> {
        if BlobStreamOffsetTypeSpec::streams_offset_size(self.header.flags) == ValueSize::Big {
            Ok(BlobStreamOffsetTypeSpec(self.read()?))
        } else {
            let small_str: u16 = self.read()?;
            Ok(BlobStreamOffsetTypeSpec(small_str as u32))
        }
    }
}

/// 1-based index of a GUID in the `#GUID` heap; 0 means none. Read it with
/// [`GuidStream::read_guid`](crate::dotnet::md::streams::GuidStream::read_guid).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct GuidStreamOffset(pub u32);

impl StreamsOffsetSize for GuidStreamOffset {
    fn streams_offset_size(flags: MDStreamFlags) -> ValueSize {
        if flags.contains(MDStreamFlags::BigGUID) {
            ValueSize::Big
        } else {
            ValueSize::Small
        }
    }
}

impl<'a> ReadData<GuidStreamOffset> for TablesStreamReader<'a> {
    fn read(&mut self) -> Result<GuidStreamOffset> {
        if GuidStreamOffset::streams_offset_size(self.header.flags) == ValueSize::Big {
            Ok(GuidStreamOffset(self.read()?))
        } else {
            let small_str: u16 = self.read()?;
            Ok(GuidStreamOffset(small_str as u32))
        }
    }
}
