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
            streams::tables_stream::{
                coded_tokens::*,
                metadata::{TableRowCount, TableRows},
                *,
            },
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
        for (rid, data) in std::mem::take(&mut self.pending_field_rvas) {
            self.field_data
                .resize(align_up(self.field_data.len(), 8), 0);
            let rva = field_data_rva + self.field_data.len() as u32;
            self.field_data.extend_from_slice(&data);
            self.rows.field_rva.push(FieldRVATableRow {
                rva,
                field: FieldTableOffset(rid),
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

    fn table_rows(&self) -> TableRows {
        let r = &self.rows;
        let c = |n: usize| TableRowCount(n as u32);
        TableRows {
            module: c(r.module.len()),
            type_ref: c(r.type_ref.len()),
            type_def: c(r.type_def.len()),
            field: c(r.field.len()),
            method: c(r.method.len()),
            param: c(r.param.len()),
            interface_impl: c(r.interface_impl.len()),
            member_ref: c(r.member_ref.len()),
            constant: c(r.constant.len()),
            custom_attribute: c(r.custom_attribute.len()),
            field_marshal: c(r.field_marshal.len()),
            decl_security: c(r.decl_security.len()),
            class_layout: c(r.class_layout.len()),
            field_layout: c(r.field_layout.len()),
            stand_alone_sig: c(r.stand_alone_sig.len()),
            event_map: c(r.event_map.len()),
            event: c(r.event.len()),
            property_map: c(r.property_map.len()),
            property: c(r.property.len()),
            method_semantics: c(r.method_semantics.len()),
            method_impl: c(r.method_impl.len()),
            module_ref: c(r.module_ref.len()),
            type_spec: c(r.type_spec.len()),
            impl_map: c(r.impl_map.len()),
            field_rva: c(r.field_rva.len()),
            assembly: c(r.assembly.len()),
            assembly_ref: c(r.assembly_ref.len()),
            file: c(r.file.len()),
            exported_type: c(r.exported_type.len()),
            manifest_resource: c(r.manifest_resource.len()),
            nested_class: c(r.nested_class.len()),
            generic_param: c(r.generic_param.len()),
            method_spec: c(r.method_spec.len()),
            generic_param_constraint: c(r.generic_param_constraint.len()),
            ..Default::default()
        }
    }

    fn tables_stream(&self) -> Result<Vec<u8>> {
        let rows = self.table_rows();
        let coded = CodedTokenSizes::from_header(&rows);
        let mut flags = MDStreamFlags::empty();
        if self.strings.data.len() > 0xFFFF {
            flags |= MDStreamFlags::BigStrings;
        }
        if self.guids.data.len() / 16 > 0xFFFF {
            flags |= MDStreamFlags::BigGUID;
        }
        if self.blobs.data.len() > 0xFFFF {
            flags |= MDStreamFlags::BigBlob;
        }

        let mut w = RowWriter {
            buf: Vec::new(),
            rows: &rows,
            flags,
            coded: &coded,
            overflow: None,
        };

        let r = &self.rows;
        let mut valid = 0u64;
        let mut counts = Vec::new();
        macro_rules! tables {
            ($($bit:literal => $field:ident),* $(,)?) => {
                $(
                    {
                        // The advertised count is the real row count unless the
                        // mid-build seam overrode it (an oversized/mismatched
                        // count trick); the row bodies below are written as-is.
                        let actual = r.$field.len() as u32;
                        let advertised = self
                            .row_count_overrides
                            .get(&$bit)
                            .copied()
                            .unwrap_or(actual);
                        if actual != 0 || advertised != 0 {
                            valid |= 1 << $bit;
                            counts.push(advertised);
                        }
                    }
                )*
                $(
                    for row in &r.$field {
                        row.write_row(&mut w);
                    }
                )*
            };
        }
        tables! {
            0x00 => module,
            0x01 => type_ref,
            0x02 => type_def,
            0x04 => field,
            0x06 => method,
            0x08 => param,
            0x09 => interface_impl,
            0x0A => member_ref,
            0x0B => constant,
            0x0C => custom_attribute,
            0x0D => field_marshal,
            0x0E => decl_security,
            0x0F => class_layout,
            0x10 => field_layout,
            0x11 => stand_alone_sig,
            0x12 => event_map,
            0x14 => event,
            0x15 => property_map,
            0x17 => property,
            0x18 => method_semantics,
            0x19 => method_impl,
            0x1A => module_ref,
            0x1B => type_spec,
            0x1C => impl_map,
            0x1D => field_rva,
            0x20 => assembly,
            0x23 => assembly_ref,
            0x26 => file,
            0x27 => exported_type,
            0x28 => manifest_resource,
            0x29 => nested_class,
            0x2A => generic_param,
            0x2B => method_spec,
            0x2C => generic_param_constraint,
        }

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

        // The advertised SORTED mask; `UnsortedTablesHook` clears the bits of
        // tables it leaves unsorted, to keep the header honest.
        let sorted = self.sorted_mask;
        let mut out = Vec::new();
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&[2, 0, flags.bits(), 1]);
        out.extend_from_slice(&valid.to_le_bytes());
        out.extend_from_slice(&sorted.to_le_bytes());
        for count in counts {
            out.extend_from_slice(&count.to_le_bytes());
        }
        out.extend_from_slice(&w.buf);
        Ok(out)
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

    pub(super) fn metadata(&mut self) -> Result<Vec<u8>> {
        let mut version = self.module.runtime_version.as_bytes().to_vec();
        version.push(0);

        // The heaps aren't read after their stream is built, so move their
        // backing buffers out instead of cloning them.
        let standard: [(Cow<'static, str>, Vec<u8>); 5] = [
            (Cow::Borrowed("#~"), pad4(self.tables_stream()?)),
            (
                Cow::Borrowed("#Strings"),
                pad4(std::mem::take(&mut self.strings.data)),
            ),
            (
                Cow::Borrowed("#US"),
                pad4(std::mem::take(&mut self.user_strings.data)),
            ),
            (Cow::Borrowed("#GUID"), std::mem::take(&mut self.guids.data)),
            (
                Cow::Borrowed("#Blob"),
                pad4(std::mem::take(&mut self.blobs.data)),
            ),
        ];

        if self.extra_streams.is_empty() && self.leading_streams.is_empty() {
            // The common no-hook path: emit the fixed five streams directly,
            // with no owned stream list to allocate.
            Ok(serialize_metadata_root(&version, &standard))
        } else {
            // Streams requested through the mid-build seam. Only this path
            // builds an owned list. Order: `#~`, then any leading (decoy)
            // streams, then the standard heaps, then trailing extra streams.
            // Leading decoys sit before the genuine heaps so a first-wins parser
            // binds them, while the runtime (last-wins) still uses the real heap.
            let mut standard = standard.into_iter();
            let mut streams: Vec<(Cow<'static, str>, Vec<u8>)> = Vec::new();
            // `#~` stays first.
            streams.push(standard.next().expect("standard streams start with #~"));
            for (name, data) in std::mem::take(&mut self.leading_streams) {
                streams.push((Cow::Owned(name), pad4(data)));
            }
            streams.extend(standard);
            for (name, data) in std::mem::take(&mut self.extra_streams) {
                streams.push((Cow::Owned(name), pad4(data)));
            }
            Ok(serialize_metadata_root(&version, &streams))
        }
    }
}

/// Pads `data` up to a 4-byte boundary with zeros.
pub(super) fn pad4(mut data: Vec<u8>) -> Vec<u8> {
    data.resize(align_up(data.len(), 4), 0);
    data
}

/// Serializes a BSJB metadata root: the signature, the (already NUL-terminated)
/// `version` string, and a stream directory followed by each stream's bytes.
/// Shared by the PE metadata root and the standalone Portable-PDB root.
pub(super) fn serialize_metadata_root(
    version: &[u8],
    streams: &[(Cow<'_, str>, Vec<u8>)],
) -> Vec<u8> {
    let version = pad4(version.to_vec());
    let header_size = 16
        + version.len()
        + 4
        + streams
            .iter()
            .map(|(name, _)| 8 + align_up(name.len() + 1, 4))
            .sum::<usize>();

    let mut out = Vec::new();
    out.extend_from_slice(&0x424A_5342u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(version.len() as u32).to_le_bytes());
    out.extend_from_slice(&version);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(streams.len() as u16).to_le_bytes());

    let mut offset = header_size;
    for (name, data) in streams {
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        let mut name = name.as_bytes().to_vec();
        name.push(0);
        out.extend_from_slice(&pad4(name));
        offset += data.len();
    }
    debug_assert_eq!(out.len(), header_size);
    for (_, data) in streams {
        out.extend_from_slice(data);
    }
    out
}
