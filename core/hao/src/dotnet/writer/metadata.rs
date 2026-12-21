//! Finishing the tables and serializing the metadata root, its streams and the
//! `#~` tables stream.

use std::borrow::Cow;

use pewter::pe::definition::align_up;

use super::tables::*;
use super::*;

use crate::{
    dotnet::{
        entries::*,
        md::{
            streams::tables_stream::{coded_tokens::*, metadata::TableRows, *},
            MDStreamFlags,
        },
    },
    error::Result,
};

impl<'m> ModuleWriter<'m> {
    pub(super) fn finish_tables(
        &mut self,
        mut security: Vec<(HasDeclSecurityToken, u32, DeclSecurity)>,
    ) -> Result<()> {
        security.sort_by_key(|(target, rid, _)| CodedToken::new(*target, *rid).encode());
        for (target, rid, s) in security {
            let permission_set = self.blob(&s.permission_set)?;
            self.rows.decl_security.push(DeclSecurityTableRow {
                action: s.action,
                parent: CodedToken::new(target, rid),
                permission_set,
            });
            let security_rid = self.rows.decl_security.len() as u32;
            self.custom_attributes(
                HasCustomAttributeToken::DeclSecurity,
                security_rid,
                &s.custom_attributes,
            )?;
        }

        self.flush_references()?;

        let field_data_rva = self.section_rva + align_up(self.code.len(), 8) as u32;
        for (rid, offset) in std::mem::take(&mut self.pending_field_rvas) {
            self.rows.field_rva.push(FieldRVATableRow {
                rva: field_data_rva + offset,
                field: FieldTableOffset::new(rid),
            });
        }

        // The runtime requires these tables sorted by their key. Reuse the one
        // key-sort routine the mid-build seam exposes (`MetadataEdit::sort_table`)
        // so the keys live in one place. Leaving them unsorted is a
        // (runtime-tolerated) trick that trips naive parsers; it is reached
        // through the seam (see `UnsortedTablesHook`), which reorders them
        // *after* this sort. InterfaceImpl goes first: sorting it renumbers the
        // CustomAttribute parents that point at it, before those are sorted.
        for table in [
            MetadataTable::InterfaceImpl,
            MetadataTable::Constant,
            MetadataTable::CustomAttribute,
            MetadataTable::FieldMarshal,
            MetadataTable::MethodSemantics,
            MetadataTable::ImplMap,
            MetadataTable::FieldLayout,
            MetadataTable::FieldRVA,
            MetadataTable::ClassLayout,
            MetadataTable::NestedClass,
            MetadataTable::MethodImpl,
        ] {
            self.rows.sort_table(table);
        }
        Ok(())
    }

    /// Borrows the assembled rows and heaps as a [`MetadataEdit`], the handle
    /// the mid-build write seam hands to each [`WriterHook::on_metadata`].
    pub(super) fn metadata_edit(&mut self) -> MetadataEdit<'_> {
        MetadataEdit {
            rows: &mut self.rows,
            strings: &mut self.strings,
            blobs: &mut self.blobs,
            guids: &self.guids,
            row_count_overrides: &mut self.row_count_overrides,
            extra_streams: &mut self.extra_streams,
            leading_streams: &mut self.leading_streams,
            sorted_mask: &mut self.sorted_mask,
        }
    }

    /// Moves the finished rows and heaps out of the writer, ready to serialize.
    pub(super) fn take_metadata(&mut self) -> MetadataRoot {
        let tables = TablesStream::new(
            std::mem::take(&mut self.rows),
            &self.row_count_overrides,
            self.sorted_mask,
            HeapFlags {
                big_strings: self.strings.data.len() > 0xFFFF,
                big_guids: self.guids.data.len() / 16 > 0xFFFF,
                big_blobs: self.blobs.data.len() > 0xFFFF,
            },
        );

        // Order: `#~`, then any leading (decoy) streams, then the standard
        // heaps, then trailing extra streams. Leading decoys sit before the
        // genuine heaps so a first-wins parser binds them, while the runtime
        // (last-wins) still uses the real heap.
        let owned = |(name, data): (String, Vec<u8>)| (Cow::Owned(name), data);
        let mut heaps: Vec<(Cow<'static, str>, Vec<u8>)> = Vec::new();
        heaps.extend(
            std::mem::take(&mut self.leading_streams)
                .into_iter()
                .map(owned),
        );
        heaps.extend([
            (
                Cow::Borrowed("#Strings"),
                std::mem::take(&mut self.strings).data,
            ),
            (
                Cow::Borrowed("#US"),
                std::mem::take(&mut self.user_strings).data,
            ),
            (Cow::Borrowed("#GUID"), std::mem::take(&mut self.guids).data),
            (Cow::Borrowed("#Blob"), std::mem::take(&mut self.blobs).data),
        ]);
        heaps.extend(
            std::mem::take(&mut self.extra_streams)
                .into_iter()
                .map(owned),
        );

        MetadataRoot {
            version: self.module.runtime_version.clone(),
            tables,
            heaps,
        }
    }
}

/// The PE's metadata, ready to serialize: the `#~` stream and the streams that
/// follow it.
pub(super) struct MetadataRoot {
    version: String,
    tables: TablesStream,
    heaps: Vec<(Cow<'static, str>, Vec<u8>)>,
}

impl MetadataRoot {
    fn stream_sizes(&self) -> Vec<(&str, usize)> {
        std::iter::once(("#~", self.tables.len()))
            .chain(
                self.heaps
                    .iter()
                    .map(|(name, data)| (name.as_ref(), data.len())),
            )
            .collect()
    }

    /// How many bytes [`write_to`](Self::write_to) appends.
    pub(super) fn len(&self) -> usize {
        let streams = self.stream_sizes();
        root_header_len(&self.version, &streams)
            + streams
                .iter()
                .map(|&(_, len)| align_up(len, 4))
                .sum::<usize>()
    }

    /// Appends the whole metadata root to `out`.
    pub(super) fn write_to(self, out: &mut Vec<u8>) -> Result<()> {
        write_root_header(out, &self.version, &self.stream_sizes());
        let tables_start = out.len();
        self.tables.write_to(out)?;
        debug_assert_eq!(out.len() - tables_start, self.tables.len());
        pad_stream(out, tables_start);
        drop(self.tables);
        for (_, data) in self.heaps {
            write_stream(out, &data);
        }
        Ok(())
    }
}

/// Which heaps are too large for 2-byte offsets.
struct HeapFlags {
    big_strings: bool,
    big_guids: bool,
    big_blobs: bool,
}

/// The `#~` stream: its rows, with everything that decides their encoding.
struct TablesStream {
    rows: Rows,
    row_counts: TableRows,
    coded: CodedTokenSizes,
    flags: MDStreamFlags,
    valid: u64,
    /// The advertised `SORTED` mask; `UnsortedTablesHook` clears the bits of
    /// tables it leaves unsorted, to keep the header honest.
    sorted: u64,
    advertised_counts: Vec<u32>,
    rows_len: usize,
}

impl TablesStream {
    fn new(
        rows: Rows,
        row_count_overrides: &HashMap<u8, u32>,
        sorted: u64,
        heaps: HeapFlags,
    ) -> Self {
        let mut flags = MDStreamFlags::empty();
        flags.set(MDStreamFlags::BigStrings, heaps.big_strings);
        flags.set(MDStreamFlags::BigGUID, heaps.big_guids);
        flags.set(MDStreamFlags::BigBlob, heaps.big_blobs);

        let row_counts = rows.table_rows();
        let coded = CodedTokenSizes::from_header(&row_counts);
        let (valid, advertised_counts) = rows.advertised_counts(row_count_overrides);
        let rows_len = rows.encoded_len(&mut RowWriter {
            buf: &mut Vec::new(),
            rows: &row_counts,
            flags,
            coded: &coded,
            overflow: None,
        });
        Self {
            rows,
            row_counts,
            coded,
            flags,
            valid,
            sorted,
            advertised_counts,
            rows_len,
        }
    }

    /// The stream's length before padding.
    fn len(&self) -> usize {
        24 + self.advertised_counts.len() * 4 + self.rows_len
    }

    fn write_to(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&[2, 0, self.flags.bits(), 1]);
        out.extend_from_slice(&self.valid.to_le_bytes());
        out.extend_from_slice(&self.sorted.to_le_bytes());
        for count in &self.advertised_counts {
            out.extend_from_slice(&count.to_le_bytes());
        }

        let mut w = RowWriter {
            buf: out,
            rows: &self.row_counts,
            flags: self.flags,
            coded: &self.coded,
            overflow: None,
        };
        self.rows.write_rows(&mut w);
        if let Some(value) = w.overflow {
            // Readers size an index column from the target's row count alone,
            // so a table of exactly 0xFFFF rows gets 2-byte indexes and the
            // one-past-the-end start of an empty trailing run (0x10000) has no
            // encoding.
            return Err(err(format!(
                "metadata index {value:#x} does not fit its 2-byte column (an \
                 empty member run after a table of exactly 65535 rows, or an \
                 out-of-range edit)"
            )));
        }
        Ok(())
    }
}

/// The stored length of a version or stream name: NUL-terminated and padded to
/// 4 bytes.
fn padded_name_len(name: &str) -> usize {
    align_up(name.len() + 1, 4)
}

/// Appends `name`, NUL-terminated and padded to 4 bytes.
fn write_padded_name(out: &mut Vec<u8>, name: &str) {
    let end = out.len() + padded_name_len(name);
    out.extend_from_slice(name.as_bytes());
    out.resize(end, 0);
}

/// The length of the header [`write_root_header`] writes.
fn root_header_len(version: &str, streams: &[(&str, usize)]) -> usize {
    let directory: usize = streams
        .iter()
        .map(|(name, _)| 8 + padded_name_len(name))
        .sum();
    16 + padded_name_len(version) + 4 + directory
}

/// Appends a BSJB metadata root's header: the signature, the version string and
/// the stream directory. `streams` gives each stream's name and unpadded
/// length; the caller then appends the streams in that order, each with
/// [`write_stream`] (or padded with [`pad_stream`]). Shared by the PE metadata
/// root and the standalone Portable-PDB root.
pub(super) fn write_root_header(out: &mut Vec<u8>, version: &str, streams: &[(&str, usize)]) {
    let start = out.len();
    out.extend_from_slice(&0x424A_5342u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(padded_name_len(version) as u32).to_le_bytes());
    write_padded_name(out, version);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(streams.len() as u16).to_le_bytes());

    let mut offset = root_header_len(version, streams);
    for &(name, len) in streams {
        let padded_len = align_up(len, 4);
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        out.extend_from_slice(&(padded_len as u32).to_le_bytes());
        write_padded_name(out, name);
        offset += padded_len;
    }
    debug_assert_eq!(out.len() - start, root_header_len(version, streams));
}

/// Appends one stream's bytes, padded to 4 bytes.
pub(super) fn write_stream(out: &mut Vec<u8>, data: &[u8]) {
    let start = out.len();
    out.extend_from_slice(data);
    pad_stream(out, start);
}

/// Pads the stream that began at `start` in `out` to a 4-byte length.
fn pad_stream(out: &mut Vec<u8>, start: usize) {
    out.resize(start + align_up(out.len() - start, 4), 0);
}
