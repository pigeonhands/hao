//! Reading a standalone Portable PDB (ECMA-335 debug metadata).
//!
//! A `.pdb` is its own metadata image: a `BSJB` root whose first stream is
//! `#Pdb` (a 20-byte id, the entry-point token and the referenced type-system
//! table row counts), then a `#~` tables stream carrying the debug tables
//! (Document, MethodDebugInformation, LocalScope, LocalVariable, …) and the
//! `#Strings`/`#Blob`/`#GUID` heaps. It has no PE around it, so the stream data
//! is sliced straight from the flat buffer rather than resolved through section
//! RVAs.
//!
//! This is the raw view. [`PortablePdb`] exposes the decoded table rows and the
//! heaps; turning them into source-line and local-variable information attached
//! to a method lives one layer up.

use crate::{
    dotnet::{
        il::{
            CustomDebugInformationKind, Document, DocumentHash, DocumentLanguage, HashAlgorithm,
            SourceSpan,
        },
        md::{
            metadata_header::{MetadataHeader, StreamHeader},
            streams::{
                tables_stream::{
                    coded_tokens::{CodedToken, HasCustomDebugInformationToken},
                    metadata::{TableExistsFlags, TableRows},
                    CustomDebugInformationTableRow, DocumentTableRow, ImportScopeTableRow,
                    LocalConstantTableRow, LocalScopeTableRow, LocalVariableTableRow,
                    MethodDebugInformationTableRow, StateMachineMethodTableRow, TablesStreams,
                },
                BlobStream, GuidStream, StringsStream,
            },
        },
        signature::decode_compressed_u32,
    },
    error::{HaoError, Result},
    io::{DataReader, ReadData},
};

/// Size of a Portable PDB id: a 16-byte GUID followed by a 4-byte stamp.
const PDB_ID_SIZE: usize = 20;

/// The `#Pdb` stream (the Portable PDB debug-metadata header): the debug image's
/// id, the entry-point token, and the row counts of the type-system tables its
/// debug tables reference (which live in the matching PE, not here).
#[derive(Debug, Clone)]
pub struct PdbStreamHeader {
    /// The 20-byte id (GUID + stamp) a debugger matches against the PE's
    /// CodeView entry.
    pub id: [u8; PDB_ID_SIZE],
    /// The entry-point method token, or 0 for a PDB with no entry point.
    pub entry_point: u32,
    /// Which type-system tables the debug tables reference.
    pub referenced_tables: TableExistsFlags,
    /// Row counts for the referenced type-system tables, used to size references
    /// to them (e.g. `LocalScope.Method` → MethodDef). Non-referenced tables are
    /// 0; this is overlaid as the tables stream's *width* counts.
    pub referenced_rows: TableRows,
}

impl PdbStreamHeader {
    /// Parses a `#Pdb` stream: `id[20]`, `entry_point` (u32), the referenced
    /// table bitvector (u64), then one u32 row count per set bit in table order.
    fn parse(data: &[u8]) -> Result<Self> {
        let mut reader = DataReader::new(data);
        let id: [u8; PDB_ID_SIZE] = reader.read()?;
        let entry_point: u32 = reader.read()?;
        let referenced: u64 = reader.read()?;
        let referenced_tables = TableExistsFlags::from_bits_retain(referenced);
        // The counts are stored exactly as a `#~` header stores its row counts
        // (one u32 per set bit, in table order), so the same reader decodes them.
        let referenced_rows = TableRows::from_reader(&mut reader, referenced_tables)?;
        Ok(Self {
            id,
            entry_point,
            referenced_tables,
            referenced_rows,
        })
    }
}

/// A parsed standalone Portable PDB: its id and entry point, the debug table
/// rows, and the heaps needed to resolve the names and blobs they point at.
#[derive(Debug, Clone)]
pub struct PortablePdb<'a> {
    id: [u8; PDB_ID_SIZE],
    entry_point: u32,
    documents: Vec<DocumentTableRow>,
    method_debug: Vec<MethodDebugInformationTableRow>,
    local_scopes: Vec<LocalScopeTableRow>,
    local_variables: Vec<LocalVariableTableRow>,
    local_constants: Vec<LocalConstantTableRow>,
    import_scopes: Vec<ImportScopeTableRow>,
    state_machine_methods: Vec<StateMachineMethodTableRow>,
    custom_debug_information: Vec<CustomDebugInformationTableRow>,
    strings: StringsStream<'a>,
    blobs: BlobStream<'a>,
    guids: GuidStream<'a>,
}

impl<'a> PortablePdb<'a> {
    /// Parses a standalone `.pdb` image from its bytes.
    pub fn from_bytes(data: &'a [u8]) -> Result<Self> {
        let root = data
            .windows(4)
            .position(|w| w == b"BSJB")
            .ok_or(HaoError::BadImageFormat("no BSJB metadata root in the PDB"))?;
        let header = MetadataHeader::from_reader(&mut DataReader::new(&data[root..]))?;

        let stream = |name: &str| stream_bytes(data, root, &header.streams, name);

        let pdb = PdbStreamHeader::parse(
            stream("#Pdb").ok_or(HaoError::BadImageFormat("PDB has no #Pdb stream"))?,
        )?;

        let tables_bytes = stream("#~")
            .or_else(|| stream("#-"))
            .ok_or(HaoError::BadImageFormat("PDB has no #~ tables stream"))?;
        // Seed the width counts with the referenced type-system tables so a
        // MethodDef (etc.) reference is sized right even though that table is
        // not physically present.
        let tables =
            TablesStreams::from_reader_seeded(DataReader::new(tables_bytes), &pdb.referenced_rows)?;

        let locations = &tables.header.table_locations;
        let documents = tables
            .row_iter(locations.document)?
            .collect::<Result<_>>()?;
        let method_debug = tables
            .row_iter(locations.method_debug_information)?
            .collect::<Result<_>>()?;
        let local_scopes = tables
            .row_iter(locations.local_scope)?
            .collect::<Result<_>>()?;
        let local_variables = tables
            .row_iter(locations.local_variable)?
            .collect::<Result<_>>()?;
        let local_constants = tables
            .row_iter(locations.local_constant)?
            .collect::<Result<_>>()?;
        let import_scopes = tables
            .row_iter(locations.import_scope)?
            .collect::<Result<_>>()?;
        let state_machine_methods = tables
            .row_iter(locations.state_machine_method)?
            .collect::<Result<_>>()?;
        let custom_debug_information = tables
            .row_iter(locations.custom_debug_information)?
            .collect::<Result<_>>()?;

        // Heaps are optional; an absent one reads as empty, matching the runtime.
        let strings = match stream("#Strings") {
            Some(bytes) => StringsStream::from_reader(DataReader::new(bytes))?,
            None => StringsStream { heap_data: &[0] },
        };
        let blobs = match stream("#Blob") {
            Some(bytes) => BlobStream::from_reader(DataReader::new(bytes))?,
            None => BlobStream::from_reader(DataReader::new(&[0]))?,
        };
        let guids = match stream("#GUID") {
            Some(bytes) => GuidStream::from_reader(DataReader::new(bytes))?,
            None => GuidStream { heap_data: &[] },
        };

        Ok(Self {
            id: pdb.id,
            entry_point: pdb.entry_point,
            documents,
            method_debug,
            local_scopes,
            local_variables,
            local_constants,
            import_scopes,
            state_machine_methods,
            custom_debug_information,
            strings,
            blobs,
            guids,
        })
    }

    /// The 20-byte id a debugger matches against the PE's CodeView entry.
    pub fn id(&self) -> [u8; PDB_ID_SIZE] {
        self.id
    }

    /// The entry-point method token, or 0.
    pub fn entry_point(&self) -> u32 {
        self.entry_point
    }

    /// The Document table rows (source files).
    pub fn documents(&self) -> &[DocumentTableRow] {
        &self.documents
    }

    /// The MethodDebugInformation table rows, indexed 1:1 with the matching
    /// PE's MethodDef table (row *i* is the debug info of MethodDef rid *i+1*).
    pub fn method_debug_information(&self) -> &[MethodDebugInformationTableRow] {
        &self.method_debug
    }

    /// The LocalScope table rows.
    pub fn local_scopes(&self) -> &[LocalScopeTableRow] {
        &self.local_scopes
    }

    /// The LocalVariable table rows.
    pub fn local_variables(&self) -> &[LocalVariableTableRow] {
        &self.local_variables
    }

    /// The LocalConstant table rows (named constant locals). The constant's
    /// value signature in `#Blob` is not decoded.
    pub fn local_constants(&self) -> &[LocalConstantTableRow] {
        &self.local_constants
    }

    /// The ImportScope table rows (`using`/`import` directives). The imports
    /// blob is not decoded.
    pub fn import_scopes(&self) -> &[ImportScopeTableRow] {
        &self.import_scopes
    }

    /// The StateMachineMethod table rows: each ties an async/iterator `MoveNext`
    /// method to the user-written method that starts it (both MethodDef RIDs in
    /// the matching PE).
    pub fn state_machine_methods(&self) -> &[StateMachineMethodTableRow] {
        &self.state_machine_methods
    }

    /// The CustomDebugInformation table rows (the compiler's catch-all debug
    /// channel). Use [`custom_debug_info`](Self::custom_debug_info) to decode a
    /// row's kind and payload.
    pub fn custom_debug_information(&self) -> &[CustomDebugInformationTableRow] {
        &self.custom_debug_information
    }

    /// The `#Strings` heap (variable, constant and document-part names).
    pub fn strings(&self) -> &StringsStream<'a> {
        &self.strings
    }

    /// The `#Blob` heap (document names, sequence points, signatures).
    pub fn blobs(&self) -> &BlobStream<'a> {
        &self.blobs
    }

    /// The `#GUID` heap (document languages and hash algorithms).
    pub fn guids(&self) -> &GuidStream<'a> {
        &self.guids
    }

    /// Decodes the source [`Document`] a Document-table row describes: its path
    /// (from the document-name blob), language and optional content hash.
    pub fn document(&self, row: &DocumentTableRow) -> Result<Document> {
        let name = self.document_name(row.name.0)?;
        let language =
            DocumentLanguage::from_guid(self.guids.read_guid(row.language.0)?.to_bytes_le());
        let hash = if row.hash.0 == 0 && row.hash_algorithm.0 == 0 {
            None
        } else {
            Some(DocumentHash {
                algorithm: HashAlgorithm::from_guid(
                    self.guids.read_guid(row.hash_algorithm.0)?.to_bytes_le(),
                ),
                hash: self.blobs.read_blob(row.hash.0)?.to_vec(),
            })
        };
        Ok(Document {
            name,
            language,
            hash,
        })
    }

    /// Decodes a document-name blob: a separator byte (0 = a single part), then
    /// each path part as the compressed `#Blob` offset of its bytes. Parts are
    /// joined with the separator character.
    fn document_name(&self, blob_offset: u32) -> Result<String> {
        let blob = self.blobs.read_blob(blob_offset)?;
        let Some((&separator, rest)) = blob.split_first() else {
            return Ok(String::new());
        };
        let mut cursor = BlobCursor::new(rest);
        let mut parts: Vec<String> = Vec::new();
        while !cursor.at_end() {
            let part_offset = cursor.read_u32()?;
            parts.push(if part_offset == 0 {
                String::new()
            } else {
                String::from_utf8_lossy(self.blobs.read_blob(part_offset)?).into_owned()
            });
        }
        Ok(match separator {
            0 => parts.concat(),
            sep => parts.join(&(sep as char).to_string()),
        })
    }

    /// Decodes a method's sequence points: the IL byte offset of each point, the
    /// Document row it is in, and its source span (`None` for a hidden point).
    /// A method with no points (blob offset 0) yields an empty list. A method
    /// spanning several documents has a nil `row.document`; its blob then names
    /// the initial document and carries document-change records.
    pub fn sequence_points(
        &self,
        row: &MethodDebugInformationTableRow,
    ) -> Result<Vec<SequencePointInfo>> {
        if row.sequence_points.0 == 0 {
            return Ok(Vec::new());
        }
        decode_sequence_points(self.blobs.read_blob(row.sequence_points.0)?, row.document.0)
    }

    /// Decodes a CustomDebugInformation row: what it is attached to, its
    /// well-known [`kind`](CustomDebugInformationKind), and the raw payload
    /// bytes (the kind-specific blob layout is not decoded).
    pub fn custom_debug_info(
        &self,
        row: &CustomDebugInformationTableRow,
    ) -> Result<CustomDebugInfo<'a>> {
        Ok(CustomDebugInfo {
            parent: row.parent,
            kind: CustomDebugInformationKind::from_guid(
                self.guids.read_guid(row.kind.0)?.to_bytes_le(),
            ),
            value: self.blobs.read_blob(row.value.0)?,
        })
    }
}

/// The bytes of the last stream called `name` (the one the runtime binds), from
/// the metadata root at `root` in `data`. Stream offsets are relative to the
/// root; a corrupt offset or size is clamped to the buffer.
fn stream_bytes<'a>(
    data: &'a [u8],
    root: usize,
    streams: &[StreamHeader],
    name: &str,
) -> Option<&'a [u8]> {
    streams.iter().rev().find(|s| s.name == name).map(|s| {
        let start = root.saturating_add(s.offset as usize).min(data.len());
        let end = start.saturating_add(s.stream_size as usize).min(data.len());
        &data[start..end]
    })
}

/// A decoded CustomDebugInformation record: what the debug data is attached to,
/// its kind, and the raw payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomDebugInfo<'a> {
    /// What the debug data is attached to.
    pub parent: CodedToken<HasCustomDebugInformationToken>,
    /// The kind of data in `value`.
    pub kind: CustomDebugInformationKind,
    /// The kind-specific payload bytes (undecoded).
    pub value: &'a [u8],
}

/// One decoded sequence point: where it sits in the IL and the source it maps
/// to. The IL offset is turned into an instruction index when the points are
/// attached to a method body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequencePointInfo {
    /// IL byte offset of the point.
    pub il_offset: u32,
    /// 1-based Document table row the point's source is in.
    pub document: u32,
    /// Source span, or `None` for a hidden point.
    pub span: Option<SourceSpan>,
}

/// A cursor reading compressed integers (ECMA-335 §II.23.2) out of a blob.
struct BlobCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BlobCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn at_end(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn read_u32(&mut self) -> Result<u32> {
        let (value, len) = decode_compressed_u32(&self.data[self.pos.min(self.data.len())..])
            .ok_or(HaoError::BadImageFormat(
                "invalid compressed integer in a PDB blob",
            ))?;
        self.pos += len;
        Ok(value)
    }

    /// The signed form: a compressed unsigned value rotated so the sign is in
    /// the low bit, decoded by width (matching the writer's `encode_compressed_i32`).
    fn read_i32(&mut self) -> Result<i32> {
        let start = self.pos;
        let raw = self.read_u32()?;
        let value = (raw >> 1) as i32;
        Ok(match (raw & 1 != 0, self.pos - start) {
            (false, _) => value,
            (true, 1) => value - 0x40,
            (true, 2) => value - 0x2000,
            (true, _) => value - 0x1000_0000,
        })
    }
}

/// Decodes a sequence-points blob, the inverse of the writer's
/// `encode_sequence_points`. `method_document` is the MethodDebugInformation
/// row's Document column; when it is nil the blob header names the initial
/// document. A record with ΔIL 0 after the first switches the document.
fn decode_sequence_points(blob: &[u8], method_document: u32) -> Result<Vec<SequencePointInfo>> {
    let malformed = || HaoError::BadImageFormat("sequence point out of range in a PDB blob");
    let mut cursor = BlobCursor::new(blob);
    let _local_signature = cursor.read_u32()?;
    let mut document = if method_document == 0 {
        cursor.read_u32()?
    } else {
        method_document
    };
    let mut points = Vec::new();
    let mut il_offset = 0u32;
    let mut prev_start: Option<(u32, u16)> = None;
    let mut first = true;
    while !cursor.at_end() {
        let delta_il = cursor.read_u32()?;
        if !first && delta_il == 0 {
            document = cursor.read_u32()?;
            continue;
        }
        il_offset = if first {
            delta_il
        } else {
            il_offset.checked_add(delta_il).ok_or_else(malformed)?
        };
        first = false;

        let delta_lines = cursor.read_u32()?;
        // ΔColumns is unsigned when ΔLines is 0 (a single-line span), signed
        // otherwise — exactly how the writer chose to encode it.
        let delta_columns = if delta_lines == 0 {
            i64::from(cursor.read_u32()?)
        } else {
            i64::from(cursor.read_i32()?)
        };

        // A hidden point is ΔLines = 0 and ΔColumns = 0, with no line/column.
        if delta_lines == 0 && delta_columns == 0 {
            points.push(SequencePointInfo {
                il_offset,
                document,
                span: None,
            });
            continue;
        }

        let (start_line, start_column) = match prev_start {
            None => (i64::from(cursor.read_u32()?), i64::from(cursor.read_u32()?)),
            Some((line, column)) => (
                i64::from(line) + i64::from(cursor.read_i32()?),
                i64::from(column) + i64::from(cursor.read_i32()?),
            ),
        };
        let start_line = u32::try_from(start_line).map_err(|_| malformed())?;
        let start_column = u16::try_from(start_column).map_err(|_| malformed())?;
        prev_start = Some((start_line, start_column));

        points.push(SequencePointInfo {
            il_offset,
            document,
            span: Some(SourceSpan {
                start_line,
                start_column,
                end_line: u32::try_from(i64::from(start_line) + i64::from(delta_lines))
                    .map_err(|_| malformed())?,
                end_column: u16::try_from(i64::from(start_column) + delta_columns)
                    .map_err(|_| malformed())?,
            }),
        });
    }
    Ok(points)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compressed(values: &[u32]) -> Vec<u8> {
        let mut blob = Vec::new();
        for &value in values {
            crate::dotnet::signature::encode_compressed_u32(&mut blob, value).unwrap();
        }
        blob
    }

    #[test]
    fn a_repeated_stream_name_binds_the_last_one() {
        let header = |offset: u32, stream_size: u32| StreamHeader {
            offset,
            stream_size,
            name: "#Pdb".into(),
        };
        let data = [0u8, 1, 2, 3, 4, 5, 6, 7];
        let streams = [header(0, 2), header(4, 2)];
        assert_eq!(
            stream_bytes(&data, 1, &streams, "#Pdb"),
            Some(&[5u8, 6][..])
        );
        let streams = [header(u32::MAX, u32::MAX)];
        assert_eq!(
            stream_bytes(&data, usize::MAX, &streams, "#Pdb"),
            Some(&[][..])
        );
        assert_eq!(stream_bytes(&data, 0, &streams, "#~"), None);
    }

    #[test]
    fn nil_document_column_reads_the_initial_document() {
        // LocalSignature 0, InitialDocument 2, then one point at IL 0: line 5,
        // columns 1..3.
        let blob = compressed(&[0, 2, 0, 0, 2, 5, 1]);
        let points = decode_sequence_points(&blob, 0).unwrap();
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].document, 2);
        let span = points[0].span.unwrap();
        assert_eq!(
            (span.start_line, span.start_column, span.end_column),
            (5, 1, 3)
        );
    }

    #[test]
    fn document_record_switches_the_document() {
        // Document 1: point at IL 0 (line 5). Document record → 3. Point at
        // IL 4 (ΔLines 0, ΔColumns 2, start Δline +1 → line 6, Δcol 0).
        let mut blob = compressed(&[0, 1, 0, 0, 2, 5, 1]);
        blob.extend(compressed(&[0, 3, 4, 0, 2]));
        blob.extend([2, 0]); // signed +1, signed 0
        let points = decode_sequence_points(&blob, 0).unwrap();
        let summary: Vec<(u32, u32, u32)> = points
            .iter()
            .map(|p| (p.il_offset, p.document, p.span.unwrap().start_line))
            .collect();
        assert_eq!(summary, [(0, 1, 5), (4, 3, 6)]);
    }

    #[test]
    fn out_of_range_lines_are_an_error_not_a_wrap() {
        // Line 1, then a point whose start line moves by -5 (signed 0x77).
        let mut blob = compressed(&[0, 0, 0, 1, 1, 1]);
        blob.extend(compressed(&[1, 0, 1]));
        blob.extend([0x77, 0x00]);
        assert!(decode_sequence_points(&blob, 1).is_err());

        // Start lines that keep climbing by the largest signed delta pass the
        // u32 range (and the i32 one before it).
        let mut blob = compressed(&[0, 0, 0, 1, 0x1FFF_FFFF, 1]);
        for _ in 0..20 {
            blob.extend(compressed(&[1, 0, 1]));
            blob.extend([0xDF, 0xFF, 0xFF, 0xFE, 0x00]); // signed +0x0FFF_FFFF, then 0
        }
        assert!(decode_sequence_points(&blob, 1).is_err());

        // End column past u16.
        let blob = compressed(&[0, 0, 0, 0xFFFF, 1, 0xFFFF]);
        assert!(decode_sequence_points(&blob, 1).is_err());
    }
}
