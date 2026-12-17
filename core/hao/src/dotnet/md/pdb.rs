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
    dotnet::md::{
        metadata_header::MetadataHeader,
        streams::{
            tables_stream::{
                metadata::{TableExistsFlags, TableRows},
                DocumentTableRow, LocalScopeTableRow, LocalVariableTableRow,
                MethodDebugInformationTableRow, TablesStreams,
            },
            BlobStream, GuidStream, StringsStream,
        },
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

        // Stream offsets are relative to the metadata root. Clamp to the buffer
        // so a corrupt offset/size can't slice out of bounds.
        let stream = |name: &str| -> Option<&'a [u8]> {
            header.streams.iter().find(|s| s.name == name).map(|s| {
                let start = (root + s.offset as usize).min(data.len());
                let end = start.saturating_add(s.stream_size as usize).min(data.len());
                &data[start..end]
            })
        };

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
}
