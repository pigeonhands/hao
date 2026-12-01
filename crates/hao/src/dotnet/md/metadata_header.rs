//! The metadata root (ECMA-335 §II.24.2.1) and the stream headers that follow
//! it.

use std::borrow::Cow;

use crate::{
    error::{HaoError, Result},
    io::{DataReader, ReadData},
};

/// How the tables are stored, going by the tables stream's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataType {
    /// `#-`: the unoptimized layout, as written for Edit and Continue. It can
    /// have pointer tables and unsorted tables.
    Enc,
    /// `#~`: the optimized layout ECMA-335 describes.
    Compressed,
}
/// The metadata root (ECMA-335 §II.24.2.1): the runtime version, and headers
/// locating each stream.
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

    /// Whether the tables are in a `#~` or `#-` stream. Errors if there is neither.
    pub fn metadata_type(&self) -> Result<MetadataType> {
        self.streams
            .iter()
            .fold(None, |v, s| match (v, s.name.as_ref()) {
                (None, "#~") => Some(MetadataType::Compressed),
                (None, "#-") => Some(MetadataType::Enc),
                (_, "Schema") => Some(MetadataType::Compressed),
                _ => v,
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
            let str_view = r.view_slice(32)?;

            let stream_name = {
                let terminator = str_view
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(str_view.len());
                String::from_utf8_lossy(&str_view[..terminator])
            };

            let offset = if stream_name.len() != str_view.len() {
                (stream_name.len() + 1 + 3) & (!3)
            } else {
                str_view.len()
            };

            r.offset(offset)?;
            stream_name
        };

        Ok(Self {
            offset,
            stream_size,
            name,
        })
    }
}
