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

/// Sizes and reads a heap offset column: 4 bytes when the heap's size flag
/// is set, otherwise 2.
macro_rules! heap_offset_column {
    ($offset:ident, $big_flag:ident) => {
        impl StreamsOffsetSize for $offset {
            fn streams_offset_size(flags: MDStreamFlags) -> ValueSize {
                if flags.contains(MDStreamFlags::$big_flag) {
                    ValueSize::Big
                } else {
                    ValueSize::Small
                }
            }
        }

        impl<'a> ReadData<$offset> for TablesStreamReader<'a> {
            fn read(&mut self) -> Result<$offset> {
                if $offset::streams_offset_size(self.header.flags) == ValueSize::Big {
                    Ok($offset(self.read()?))
                } else {
                    let small: u16 = self.read()?;
                    Ok($offset(small as u32))
                }
            }
        }
    };
}

/// Byte offset of a name in the `#Strings` heap. Read it with
/// [`StringsStream::read_string`](crate::dotnet::md::streams::StringsStream::read_string).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct StringsStreamOffset(pub u32);

heap_offset_column!(StringsStreamOffset, BigStrings);

/// Byte offset of a value in the `#Blob` heap; 0 is the empty blob. Read it
/// with [`BlobStream::read_blob`](crate::dotnet::md::streams::BlobStream::read_blob).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct BlobStreamOffset(pub u32);

heap_offset_column!(BlobStreamOffset, BigBlob);

/// A [`BlobStreamOffset`] typed separately for TypeSpec signatures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct BlobStreamOffsetTypeSpec(pub u32);

heap_offset_column!(BlobStreamOffsetTypeSpec, BigBlob);

/// 1-based index of a GUID in the `#GUID` heap; 0 means none. Read it with
/// [`GuidStream::read_guid`](crate::dotnet::md::streams::GuidStream::read_guid).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct GuidStreamOffset(pub u32);

heap_offset_column!(GuidStreamOffset, BigGUID);
