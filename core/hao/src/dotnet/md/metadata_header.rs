//! The metadata root (ECMA-335 §II.24.2.1) and the stream headers that follow
//! it.

use std::borrow::Cow;

use crate::{
    error::{HaoError, Result},
    io::{DataReader, ReadData},
};

/// How the tables are stored, going by the tables stream's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MetadataType {
    /// `#-`: the unoptimized layout, as written for Edit and Continue. It can
    /// have pointer tables and unsorted tables.
    Enc,
    /// `#~`: the optimized layout ECMA-335 describes.
    Compressed,
}
/// The metadata root (ECMA-335 §II.24.2.1): the runtime version, and headers
/// locating each stream.
#[derive(Debug, Clone)]
pub struct MetadataHeader<'a> {
    /// Magic number `0x424A5342` (`BSJB`).
    pub signature: u32,
    /// Format major version, 1.
    pub major_version: u16,
    /// Format minor version, 1.
    pub minor_version: u16,
    /// Runtime version the module targets, e.g. `v4.0.30319`.
    pub version: Cow<'a, str>,
    /// Reserved, 0.
    pub flags: u8,
    /// Where each stream (`#~`, `#Strings`, ...) is.
    pub streams: Vec<StreamHeader<'a>>,
}

impl<'a> MetadataHeader<'a> {
    /// Reads the root at the reader's position. Errors if the signature isn't
    /// `BSJB`.
    pub fn from_reader(r: &mut DataReader<'a>) -> Result<Self> {
        let signature = r.read()?;

        if signature != 0x424A5342 {
            return Err(crate::error::HaoError::BadImageFormat(
                "Invalid metadata header signature",
            ));
        }

        let major_version = r.read()?;
        let minor_version = r.read()?;
        let _reserved1: u32 = r.read()?;

        let version = {
            let str_len: u32 = r.read()?;
            let raw_data = r.read_slice(str_len as usize)?;
            let terminator = raw_data
                .iter()
                .position(|x| *x == 0)
                .unwrap_or(str_len as usize);
            String::from_utf8_lossy(&raw_data[..terminator])
        };

        // Offset2ndpart
        let flags: u8 = r.read()?;

        let _reserved2: u8 = r.read()?;

        let streams = {
            let stream_count: u16 = r.read()?;
            (0..stream_count)
                .map(|_| StreamHeader::from_reader(r))
                .collect::<Result<Vec<_>>>()?
        };

        Ok(Self {
            signature,
            major_version,
            minor_version,
            version,
            flags,
            streams,
        })
    }

    /// Whether the tables are in a `#~` or `#-` stream. Errors if there is
    /// neither. With several, the last one decides, as it is the one the
    /// runtime (and hao's loader) binds.
    pub fn metadata_type(&self) -> Result<MetadataType> {
        self.streams
            .iter()
            .rev()
            .find_map(|s| match s.name.as_ref() {
                "#~" => Some(MetadataType::Compressed),
                "#-" => Some(MetadataType::Enc),
                _ => None,
            })
            .ok_or(HaoError::BadImageFormat("No #~ or #- stream found"))
    }
}

/// Locates one metadata stream (ECMA-335 §II.24.2.2).
#[derive(Debug, Clone)]
pub struct StreamHeader<'a> {
    /// Offset of the stream from the start of the metadata root.
    pub offset: u32,
    /// Size of the stream in bytes.
    pub stream_size: u32,
    /// Stream name, e.g. `#Strings`.
    pub name: Cow<'a, str>,
}

impl<'a> StreamHeader<'a> {
    /// Reads one stream header, including the name's padding to 4 bytes.
    pub fn from_reader(r: &mut DataReader<'a>) -> Result<Self> {
        let offset: u32 = r.read()?;
        let stream_size: u32 = r.read()?;

        let name = {
            // The name is a null-terminated string padded to a 4-byte boundary,
            // at most 32 bytes. Only require what is actually present: a valid
            // final stream header's padded name can end fewer than 32 bytes
            // before the stream data, so insisting on a full 32-byte view would
            // reject it.
            let max = r.remaining().min(32);
            let str_view = r.view_slice(max)?;

            let terminator =
                str_view
                    .iter()
                    .position(|c| *c == 0)
                    .ok_or(HaoError::BadImageFormat(
                        "metadata stream name is not null-terminated",
                    ))?;
            let stream_name = String::from_utf8_lossy(&str_view[..terminator]);

            // Advance by the real on-disk length: the raw name bytes plus the
            // NUL, rounded up to a 4-byte boundary. This must use the raw byte
            // count (`terminator`), not `stream_name.len()`: lossy UTF-8 expands
            // any byte >= 0x80 to U+FFFD (3 bytes), which would over-advance and
            // desync every later stream header.
            r.offset((terminator + 1 + 3) & !3)?;
            stream_name
        };

        Ok(Self {
            offset,
            stream_size,
            name,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::DataReader;

    /// A stream name containing bytes >= 0x80 must advance by its raw on-disk
    /// length, not its lossy-UTF-8 length. If it over-advances, the next stream
    /// header is read from the wrong place; reading two back to back catches it.
    #[test]
    fn high_byte_name_does_not_desync_following_header() {
        #[rustfmt::skip]
        let data: [u8; 52] = [
            // Header A: offset, size, 4-byte name [0x80, 0x80, 0x80, NUL].
            0x11, 0x11, 0x11, 0x11,
            0x22, 0x22, 0x22, 0x22,
            0x80, 0x80, 0x80, 0x00,
            // Header B: offset, size, name "#~\0\0".
            0x33, 0x33, 0x33, 0x33,
            0x44, 0x44, 0x44, 0x44,
            0x23, 0x7E, 0x00, 0x00,
            // Padding so the 32-byte `view_slice` has data for both headers.
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];

        let mut r = DataReader::new(&data);
        let a = StreamHeader::from_reader(&mut r).unwrap();
        assert_eq!(a.offset, 0x1111_1111);
        assert_eq!(a.stream_size, 0x2222_2222);

        // Only correct if header A advanced by 12 (8 + 4), not by its lossy
        // length (8 + 12).
        let b = StreamHeader::from_reader(&mut r).unwrap();
        assert_eq!(b.offset, 0x3333_3333);
        assert_eq!(b.stream_size, 0x4444_4444);
        assert_eq!(b.name, "#~");
    }

    /// A final stream header whose padded name ends fewer than 32 bytes before
    /// the end of the buffer must still read: requiring a full 32-byte view
    /// would reject an otherwise valid header.
    #[test]
    fn short_final_header_is_accepted() {
        #[rustfmt::skip]
        let data: [u8; 12] = [
            0x55, 0x55, 0x55, 0x55, // offset
            0x66, 0x66, 0x66, 0x66, // size
            0x23, 0x7E, 0x00, 0x00, // name "#~\0\0", no trailing bytes
        ];

        let mut r = DataReader::new(&data);
        let h = StreamHeader::from_reader(&mut r).unwrap();
        assert_eq!(h.offset, 0x5555_5555);
        assert_eq!(h.stream_size, 0x6666_6666);
        assert_eq!(h.name, "#~");
        assert_eq!(r.position(), 12);
    }

    /// A name with no NUL within the available bytes is malformed and must be a
    /// clean error, not a panic.
    #[test]
    fn unterminated_name_is_an_error() {
        #[rustfmt::skip]
        let data: [u8; 12] = [
            0x00, 0x00, 0x00, 0x00, // offset
            0x00, 0x00, 0x00, 0x00, // size
            0x41, 0x41, 0x41, 0x41, // name bytes with no NUL
        ];
        let mut r = DataReader::new(&data);
        assert!(StreamHeader::from_reader(&mut r).is_err());
    }

    fn header_with_streams(names: &[&'static str]) -> MetadataHeader<'static> {
        MetadataHeader {
            signature: 0x424A5342,
            major_version: 1,
            minor_version: 1,
            version: Cow::Borrowed("v4.0.30319"),
            flags: 0,
            streams: names
                .iter()
                .map(|name| StreamHeader {
                    offset: 0,
                    stream_size: 0,
                    name: Cow::Borrowed(name),
                })
                .collect(),
        }
    }

    /// The loader binds the last tables stream, so the type must come from it.
    #[test]
    fn metadata_type_follows_the_last_tables_stream() {
        let header = header_with_streams(&["#-", "#Strings", "#~"]);
        assert_eq!(header.metadata_type().unwrap(), MetadataType::Compressed);
        let header = header_with_streams(&["#~", "#-"]);
        assert_eq!(header.metadata_type().unwrap(), MetadataType::Enc);
        assert!(header_with_streams(&["Schema", "#Strings"])
            .metadata_type()
            .is_err());
    }
}
