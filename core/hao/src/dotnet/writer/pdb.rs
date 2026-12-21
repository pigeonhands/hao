//! Writing a standalone Portable PDB from a module's method debug info.
//!
//! A Portable PDB is ECMA-335 metadata in its own right: a BSJB root whose first
//! stream is `#Pdb`, followed by a `#~` tables stream carrying the debug tables
//! (Document, MethodDebugInformation, …) over the usual heaps. This builds one
//! from the [`MethodDebug`](crate::dotnet::il::MethodDebug) hanging off each
//! method body, reusing the heap builders and the shared metadata-root
//! serializer.
//!
//! MethodDebugInformation is indexed 1:1 with MethodDef, so this runs after
//! [`ModuleWriter::build`](super::ModuleWriter::build) has assigned method RIDs.

use uuid::Uuid;

use super::heaps::{BlobHeap, GuidHeap, StringsHeap, UserStringHeap};
use super::{write_root_header, write_stream, ModuleWriter};
use crate::dotnet::il::{body_il_offsets, Document, SequencePoint, SourceSpan};
use crate::dotnet::signature::encode_compressed_u32;
use crate::error::{HaoError, Result};

/// Portable-PDB table numbers (ECMA-335 Portable PDB, bits in the tables-stream
/// `Valid` mask).
const DOCUMENT: u8 = 0x30;
const METHOD_DEBUG_INFORMATION: u8 = 0x31;
const LOCAL_SCOPE: u8 = 0x32;
const LOCAL_VARIABLE: u8 = 0x33;

/// The MethodDef type-system table number, referenced by `LocalScope.Method`.
const METHOD_DEF: u8 = 0x06;

/// One Document table row — all columns are heap offsets.
struct DocumentRow {
    name: u32,
    hash_algorithm: u32,
    hash: u32,
    language: u32,
}

/// One MethodDebugInformation row.
struct MethodDebugRow {
    document: u32,
    sequence_points: u32,
}

/// One LocalScope table row. `variable_list`/`constant_list` are 1-based indexes
/// of the first child row; a scope's run ends where the next scope's begins.
struct LocalScopeRow {
    method: u32,
    import_scope: u32,
    variable_list: u32,
    constant_list: u32,
    start_offset: u32,
    length: u32,
}

/// One LocalVariable table row.
struct LocalVariableRow {
    attributes: u16,
    index: u16,
    name: u32,
}

/// A scope gathered before sorting: its method RID, resolved IL range and locals.
struct PendingScope {
    method: u32,
    start_offset: u32,
    length: u32,
    locals: Vec<crate::dotnet::il::LocalVariable>,
}

impl ModuleWriter<'_> {
    /// Builds a standalone Portable PDB from the methods' debug info, or `None`
    /// when no method carries any. Returns the PDB bytes and its 20-byte id (for
    /// the PE's debug directory to reference). Must run after `build()`.
    pub(super) fn write_portable_pdb(
        &self,
        entry_point: u32,
    ) -> Result<Option<(Vec<u8>, [u8; 20])>> {
        let methods = &self.methods.list;
        let any_debug = methods.iter().any(|m| {
            m.get()
                .body
                .as_ref()
                .and_then(|b| b.debug.as_ref())
                .is_some_and(|d| !d.is_empty())
        });
        if !any_debug {
            return Ok(None);
        }

        let mut strings = StringsHeap::default();
        let user_strings = UserStringHeap::default();
        let mut blobs = BlobHeap::default();
        let mut guids = GuidHeap::default();

        let mut documents: Vec<Document> = Vec::new();
        let mut document_rows: Vec<DocumentRow> = Vec::new();

        // One MethodDebugInformation row per MethodDef, in RID order, so row N
        // describes method N. Methods with no debug info get an empty row. Local
        // scopes are gathered across all methods and sorted afterwards.
        let mut method_debug: Vec<MethodDebugRow> = Vec::with_capacity(methods.len());
        let mut pending_scopes: Vec<PendingScope> = Vec::new();
        for (i, entry) in methods.iter().enumerate() {
            let method_rid = i as u32 + 1;
            let method = entry.get();
            let debug = method
                .body
                .as_ref()
                .and_then(|b| b.debug.as_ref())
                .filter(|d| !d.is_empty());
            let Some(debug) = debug else {
                method_debug.push(MethodDebugRow {
                    document: 0,
                    sequence_points: 0,
                });
                continue;
            };
            let body = method.body.as_ref().expect("debug implies a body");
            let offsets = body_il_offsets(body)?;
            let offset_at = |index: usize| offsets.get(index).copied().unwrap_or(0);

            let document = match &debug.document {
                Some(doc) => document_rid(
                    doc,
                    &mut documents,
                    &mut document_rows,
                    &mut blobs,
                    &mut guids,
                )?,
                None => 0,
            };
            let sequence_points = if debug.sequence_points.is_empty() {
                0
            } else if document == 0 {
                // A nil Document column would make the blob open with an
                // InitialDocument, and there is no document to name.
                return Err(HaoError::WriteError(format!(
                    "method {} has sequence points but no source document",
                    method.name
                )));
            } else {
                let blob = encode_sequence_points(&debug.sequence_points, &offsets)?;
                blobs.add(&blob)?
            };
            method_debug.push(MethodDebugRow {
                document,
                sequence_points,
            });

            for scope in &debug.scopes {
                let start = offset_at(scope.start);
                let end = offset_at(scope.end);
                pending_scopes.push(PendingScope {
                    method: method_rid,
                    start_offset: start,
                    length: end.saturating_sub(start),
                    locals: scope.locals.clone(),
                });
            }
        }

        // LocalScope must be sorted by Method, then StartOffset ascending, then
        // Length descending — SRM binary-searches it per method.
        pending_scopes.sort_by(|a, b| {
            a.method
                .cmp(&b.method)
                .then(a.start_offset.cmp(&b.start_offset))
                .then(b.length.cmp(&a.length))
        });
        let mut local_scopes: Vec<LocalScopeRow> = Vec::with_capacity(pending_scopes.len());
        let mut local_variables: Vec<LocalVariableRow> = Vec::new();
        for scope in &pending_scopes {
            let variable_list = local_variables.len() as u32 + 1;
            for local in &scope.locals {
                local_variables.push(LocalVariableRow {
                    attributes: 0,
                    index: local.index,
                    name: strings.add(&local.name)?,
                });
            }
            local_scopes.push(LocalScopeRow {
                method: scope.method,
                import_scope: 0,
                variable_list,
                // No LocalConstant table yet, so every run is empty (points to 1).
                constant_list: 1,
                start_offset: scope.start_offset,
                length: scope.length,
            });
        }

        let method_count = methods.len() as u32;
        let tables = build_tables_stream(
            &document_rows,
            &method_debug,
            &local_scopes,
            &local_variables,
            method_count,
            &strings,
            &blobs,
            &guids,
        );
        let pdb_id = pdb_id_from(&[
            &tables,
            &strings.data,
            &user_strings.data,
            &guids.data,
            &blobs.data,
            &entry_point.to_le_bytes(),
        ]);

        // #Pdb: the id, the entry-point token, the referenced type-system tables
        // and their row counts. LocalScope.Method references MethodDef, so when
        // any scope exists the MethodDef table and its row count are declared.
        let (referenced, type_system_rows) = if local_scopes.is_empty() {
            (0u64, Vec::new())
        } else {
            (1u64 << METHOD_DEF, vec![method_count])
        };
        let mut pdb = Vec::new();
        pdb.extend_from_slice(&pdb_id);
        pdb.extend_from_slice(&entry_point.to_le_bytes());
        pdb.extend_from_slice(&referenced.to_le_bytes());
        for rows in &type_system_rows {
            pdb.extend_from_slice(&rows.to_le_bytes());
        }

        let streams: [(&str, &[u8]); 6] = [
            ("#Pdb", &pdb),
            ("#~", &tables),
            ("#Strings", &strings.data),
            ("#US", &user_strings.data),
            ("#GUID", &guids.data),
            ("#Blob", &blobs.data),
        ];
        let mut out = Vec::new();
        write_root_header(
            &mut out,
            "PDB v1.0",
            &streams.map(|(name, data)| (name, data.len())),
        );
        for (_, data) in streams {
            write_stream(&mut out, data);
        }
        Ok(Some((out, pdb_id)))
    }
}

/// Gets or assigns the Document-table RID for `doc`, building its row (and its
/// heap entries) the first time it is seen.
fn document_rid(
    doc: &Document,
    documents: &mut Vec<Document>,
    rows: &mut Vec<DocumentRow>,
    blobs: &mut BlobHeap,
    guids: &mut GuidHeap,
) -> Result<u32> {
    if let Some(i) = documents.iter().position(|d| d == doc) {
        return Ok(i as u32 + 1);
    }
    documents.push(doc.clone());

    // Document name blob: a separator byte (0 = the name is a single part)
    // followed by the #Blob offset of each part as a compressed integer.
    let part = blobs.add(doc.name.as_bytes())?;
    let mut name_blob = vec![0u8];
    encode_compressed_u32(&mut name_blob, part)?;
    let name = blobs.add(&name_blob)?;

    let language = guids.add(&Uuid::from_bytes_le(doc.language.guid()));
    let (hash_algorithm, hash) = match &doc.hash {
        Some(h) => (
            guids.add(&Uuid::from_bytes_le(h.algorithm.guid())),
            blobs.add(&h.hash)?,
        ),
        None => (0, 0),
    };
    rows.push(DocumentRow {
        name,
        hash_algorithm,
        hash,
        language,
    });
    Ok(rows.len() as u32)
}

/// Assembles the debug `#~` tables stream (Document, MethodDebugInformation,
/// LocalScope, LocalVariable). `method_count` sizes the LocalScope.Method column,
/// which references the type-system MethodDef table declared in `#Pdb`.
#[allow(clippy::too_many_arguments)]
fn build_tables_stream(
    documents: &[DocumentRow],
    method_debug: &[MethodDebugRow],
    local_scopes: &[LocalScopeRow],
    local_variables: &[LocalVariableRow],
    method_count: u32,
    strings: &StringsHeap,
    blobs: &BlobHeap,
    guids: &GuidHeap,
) -> Vec<u8> {
    let big_strings = strings.data.len() > 0xFFFF;
    let big_guid = guids.data.len() / 16 > 0xFFFF;
    let big_blob = blobs.data.len() > 0xFFFF;
    let big_document = documents.len() > 0xFFFF;
    let big_method = method_count > 0xFFFF;
    let big_variable = local_variables.len() > 0xFFFF;

    let mut valid = 0u64;
    let mut sorted = 0u64;
    let mut counts: Vec<u32> = Vec::new();
    if !documents.is_empty() {
        valid |= 1 << DOCUMENT;
        counts.push(documents.len() as u32);
    }
    if !method_debug.is_empty() {
        valid |= 1 << METHOD_DEBUG_INFORMATION;
        counts.push(method_debug.len() as u32);
    }
    if !local_scopes.is_empty() {
        valid |= 1 << LOCAL_SCOPE;
        sorted |= 1 << LOCAL_SCOPE; // sorted by method, start, length
        counts.push(local_scopes.len() as u32);
    }
    if !local_variables.is_empty() {
        valid |= 1 << LOCAL_VARIABLE;
        counts.push(local_variables.len() as u32);
    }

    let mut rows = Vec::new();
    for d in documents {
        push_sized(&mut rows, d.name, big_blob);
        push_sized(&mut rows, d.hash_algorithm, big_guid);
        push_sized(&mut rows, d.hash, big_blob);
        push_sized(&mut rows, d.language, big_guid);
    }
    for m in method_debug {
        push_sized(&mut rows, m.document, big_document);
        push_sized(&mut rows, m.sequence_points, big_blob);
    }
    for s in local_scopes {
        push_sized(&mut rows, s.method, big_method);
        push_sized(&mut rows, s.import_scope, false); // ImportScope table: deferred (0 rows)
        push_sized(&mut rows, s.variable_list, big_variable);
        push_sized(&mut rows, s.constant_list, false); // LocalConstant table: deferred (0 rows)
        rows.extend_from_slice(&s.start_offset.to_le_bytes()); // fixed uint32
        rows.extend_from_slice(&s.length.to_le_bytes()); // fixed uint32
    }
    for v in local_variables {
        rows.extend_from_slice(&v.attributes.to_le_bytes()); // fixed uint16
        rows.extend_from_slice(&v.index.to_le_bytes()); // fixed uint16
        push_sized(&mut rows, v.name, big_strings);
    }

    let heap_sizes = (big_strings as u8) | ((big_guid as u8) << 1) | ((big_blob as u8) << 2);
    let mut out = Vec::new();
    out.extend_from_slice(&0u32.to_le_bytes()); // reserved
    out.extend_from_slice(&[2, 0, heap_sizes, 1]); // major, minor, heap sizes, reserved
    out.extend_from_slice(&valid.to_le_bytes());
    out.extend_from_slice(&sorted.to_le_bytes());
    for c in &counts {
        out.extend_from_slice(&c.to_le_bytes());
    }
    out.extend_from_slice(&rows);
    out
}

/// Encodes a method's sequence points blob (ECMA-335 Portable PDB). `offsets`
/// maps instruction index to IL byte offset. The method's one document is set
/// in MethodDebugInformation.Document, so the blob has no InitialDocument and
/// no document records. Points sharing an IL offset collapse to the last one,
/// since a second record at the same offset would read as a document record.
fn encode_sequence_points(points: &[SequencePoint], offsets: &[u32]) -> Result<Vec<u8>> {
    let mut resolved: Vec<(u32, Option<SourceSpan>)> = points
        .iter()
        .map(|p| (offsets.get(p.instruction).copied().unwrap_or(0), p.span))
        .collect();
    // Stable, so of the points at one offset the last added stays last.
    resolved.sort_by_key(|(il, _)| *il);
    let mut deduped: Vec<(u32, Option<SourceSpan>)> = Vec::with_capacity(resolved.len());
    for point in resolved {
        match deduped.last_mut() {
            Some(last) if last.0 == point.0 => *last = point,
            Some(_) | None => deduped.push(point),
        }
    }

    let mut buf = Vec::new();
    // Header: LocalSignature RID. Left 0 (the field is informational — local
    // names come from the LocalVariable table, which the writer emits directly).
    encode_compressed_u32(&mut buf, 0)?;

    let mut first = true;
    let mut prev_il = 0u32;
    let mut prev_start: Option<(u32, u16)> = None;
    for (il, span) in deduped {
        encode_compressed_u32(&mut buf, if first { il } else { il - prev_il })?;
        prev_il = il;
        first = false;

        match span {
            // A hidden point is ΔLines = 0, ΔColumns = 0 and nothing else.
            None => {
                encode_compressed_u32(&mut buf, 0)?;
                encode_compressed_u32(&mut buf, 0)?;
            }
            Some(s) => {
                let delta_lines = s.end_line.checked_sub(s.start_line).ok_or_else(|| {
                    HaoError::WriteError(format!("sequence point ends before it starts: {s:?}"))
                })?;
                let delta_columns = s.end_column as i32 - s.start_column as i32;
                if delta_lines == 0 && delta_columns <= 0 {
                    // Zero would read as a hidden point, negative can't be stored.
                    return Err(HaoError::WriteError(format!(
                        "single-line sequence point must end after its start column: {s:?}"
                    )));
                }
                encode_compressed_u32(&mut buf, delta_lines)?;
                if delta_lines == 0 {
                    encode_compressed_u32(&mut buf, delta_columns as u32)?;
                } else {
                    encode_compressed_i32(&mut buf, delta_columns)?;
                }
                match prev_start {
                    None => {
                        encode_compressed_u32(&mut buf, s.start_line)?;
                        encode_compressed_u32(&mut buf, s.start_column as u32)?;
                    }
                    Some((pl, pc)) => {
                        encode_compressed_i32(&mut buf, s.start_line as i32 - pl as i32)?;
                        encode_compressed_i32(&mut buf, s.start_column as i32 - pc as i32)?;
                    }
                }
                prev_start = Some((s.start_line, s.start_column));
            }
        }
    }
    Ok(buf)
}

/// Writes `value` as a 2- or 4-byte little-endian column.
fn push_sized(buf: &mut Vec<u8>, value: u32, big: bool) {
    if big {
        buf.extend_from_slice(&value.to_le_bytes());
    } else {
        buf.extend_from_slice(&(value as u16).to_le_bytes());
    }
}

/// ECMA-335 compressed *signed* integer (II.23.2), matching the signature
/// writer's encoding. Errors past the 29-bit range.
fn encode_compressed_i32(buf: &mut Vec<u8>, value: i32) -> Result<()> {
    let (raw, bits) = match value {
        -0x40..=0x3F => ((value as u32) & 0x7F, 7),
        -0x2000..=0x1FFF => ((value as u32) & 0x3FFF, 14),
        -0x1000_0000..=0x0FFF_FFFF => ((value as u32) & 0x1FFF_FFFF, 29),
        _ => return Err(HaoError::ValueTooLarge("compressed signed integer")),
    };
    let mask = (1u32 << bits) - 1;
    let rotated = ((raw << 1) & mask) | (raw >> (bits - 1));
    match bits {
        7 => buf.push(rotated as u8),
        14 => buf.extend_from_slice(&((rotated as u16) | 0x8000).to_be_bytes()),
        _ => buf.extend_from_slice(&(rotated | 0xC000_0000).to_be_bytes()),
    }
    Ok(())
}

/// A deterministic (non-cryptographic) 20-byte PDB id folded from `parts` (every
/// stream's content), so the PE's debug directory and the PDB agree, a re-write
/// is reproducible, and any change to the PDB changes its id.
fn pdb_id_from(parts: &[&[u8]]) -> [u8; 20] {
    let mut id = [0u8; 20];
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let bytes = parts.iter().flat_map(|part| part.iter());
    for (i, &b) in bytes.enumerate() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        id[i % 20] ^= (h >> ((i % 8) * 8)) as u8;
    }
    if id.iter().all(|&b| b == 0) {
        id[0] = 1;
    }
    id
}

#[cfg(test)]
mod tests {
    use super::{DOCUMENT, LOCAL_SCOPE, LOCAL_VARIABLE, METHOD_DEBUG_INFORMATION, METHOD_DEF};
    use crate::dotnet::entries::well_known::SystemType;
    use crate::dotnet::entries::{Method, TypeDef};
    use crate::dotnet::il::{Document, Emitter, LocalVariable, SourceSpan};
    use crate::dotnet::md::streams::tables_stream::TypeAttributes;
    use crate::dotnet::module::{ModuleKind, TargetRuntime};
    use crate::dotnet::signature::{MethodSig, TypeSig};
    use crate::dotnet::WriterOptions;
    use crate::Module;

    fn align4(n: usize) -> usize {
        (n + 3) & !3
    }

    /// Splits a BSJB metadata root into `(name, bytes)` per stream.
    fn parse_streams(root: &[u8]) -> Vec<(String, Vec<u8>)> {
        assert_eq!(&root[0..4], &0x424A_5342u32.to_le_bytes(), "BSJB signature");
        let version_len = u32::from_le_bytes(root[12..16].try_into().unwrap()) as usize;
        let mut off = 16 + version_len;
        off += 2; // flags
        let count = u16::from_le_bytes(root[off..off + 2].try_into().unwrap()) as usize;
        off += 2;
        let mut out = Vec::new();
        for _ in 0..count {
            let s_off = u32::from_le_bytes(root[off..off + 4].try_into().unwrap()) as usize;
            let s_size = u32::from_le_bytes(root[off + 4..off + 8].try_into().unwrap()) as usize;
            off += 8;
            let name_start = off;
            while root[off] != 0 {
                off += 1;
            }
            let name = String::from_utf8(root[name_start..off].to_vec()).unwrap();
            off = name_start + align4(name.len() + 1);
            out.push((name, root[s_off..s_off + s_size].to_vec()));
        }
        out
    }

    /// Reads an ECMA-335 compressed unsigned integer, advancing `p`.
    fn read_u(data: &[u8], p: &mut usize) -> u32 {
        let b0 = data[*p];
        if b0 & 0x80 == 0 {
            *p += 1;
            b0 as u32
        } else if b0 & 0x40 == 0 {
            let v = (((b0 & 0x3F) as u32) << 8) | data[*p + 1] as u32;
            *p += 2;
            v
        } else {
            let v = (((b0 & 0x1F) as u32) << 24)
                | ((data[*p + 1] as u32) << 16)
                | ((data[*p + 2] as u32) << 8)
                | data[*p + 3] as u32;
            *p += 4;
            v
        }
    }

    /// Reads an ECMA-335 compressed signed integer, advancing `p`.
    fn read_i(data: &[u8], p: &mut usize) -> i32 {
        let b0 = data[*p];
        let (val, bits) = if b0 & 0x80 == 0 {
            (b0 as u32 & 0x7F, 7u32)
        } else if b0 & 0x40 == 0 {
            ((((b0 & 0x3F) as u32) << 8) | data[*p + 1] as u32, 14)
        } else {
            (
                (((b0 & 0x1F) as u32) << 24)
                    | ((data[*p + 1] as u32) << 16)
                    | ((data[*p + 2] as u32) << 8)
                    | data[*p + 3] as u32,
                29,
            )
        };
        *p += match bits {
            7 => 1,
            14 => 2,
            _ => 4,
        };
        // Un-rotate: the stored value is the `bits`-bit field rotated left by 1.
        let mask = (1u32 << bits) - 1;
        let raw = ((val >> 1) | ((val & 1) << (bits - 1))) & mask;
        if raw & (1 << (bits - 1)) != 0 {
            raw as i64 as i32 - (1i64 << bits) as i32
        } else {
            raw as i32
        }
    }

    #[test]
    fn emits_documents_and_sequence_points_a_reader_can_decode() {
        fn span(line: u32) -> SourceSpan {
            SourceSpan {
                start_line: line,
                start_column: 1,
                end_line: line,
                end_column: 2,
            }
        }

        let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "Demo",
            "Program",
            Some(object),
        ));
        program.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(|e| {
                    e.set_document(Document::new("Program.cs"));
                    e.sequence_point(span(10)).ldc_i4(1); // IL offset 0
                    e.hidden_sequence_point().pop(); // IL offset 1
                    e.sequence_point(span(11)).ret(); // IL offset 2
                }),
            ),
        );

        let out = module
            .write_with_debug(WriterOptions::default().emit_pdb("Demo.pdb"))
            .expect("write with debug");
        let pdb = out.pdb.expect("a PDB was emitted");

        let streams = parse_streams(&pdb);
        // #Pdb must come first, then the debug tables and heaps.
        assert_eq!(streams[0].0, "#Pdb", "#Pdb stream is first");
        assert!(streams.iter().any(|(n, _)| n == "#~"));
        assert!(streams.iter().any(|(n, _)| n == "#Blob"));

        let find = |name: &str| streams.iter().find(|(n, _)| n == name).unwrap().1.clone();
        let pdb_stream = find("#Pdb");
        // 20-byte id (nonzero) + entry-point token (0) + no referenced tables.
        assert_eq!(pdb_stream.len(), 32);
        assert!(pdb_stream[0..20].iter().any(|&b| b != 0), "id is nonzero");
        assert_eq!(&pdb_stream[20..24], &0u32.to_le_bytes(), "no entry point");
        assert_eq!(
            &pdb_stream[24..32],
            &0u64.to_le_bytes(),
            "no referenced tables"
        );

        // Decode the debug tables (#~). A tiny PDB keeps every heap small, so all
        // heap/table columns are 2 bytes wide.
        let tables = find("#~");
        assert_eq!(tables[6], 0, "heap-size flags: all heaps small");
        let valid = u64::from_le_bytes(tables[8..16].try_into().unwrap());
        assert_ne!(valid & (1 << DOCUMENT), 0, "Document table present");
        assert_ne!(
            valid & (1 << METHOD_DEBUG_INFORMATION),
            0,
            "MethodDebugInformation table present"
        );
        let num_tables = valid.count_ones() as usize;
        let mut off = 24;
        let doc_count = u32::from_le_bytes(tables[off..off + 4].try_into().unwrap()) as usize;
        let mdi_count = u32::from_le_bytes(tables[off + 4..off + 8].try_into().unwrap()) as usize;
        assert_eq!(doc_count, 1, "one document");
        off = 24 + 4 * num_tables;

        // Skip the Document rows (4 columns × 2 bytes) to the MethodDebugInformation
        // rows (document rid + sequence-points blob, 2 bytes each).
        off += doc_count * 8;
        let blob = find("#Blob");
        let mut seq_blob_off = None;
        for _ in 0..mdi_count {
            let _document = u16::from_le_bytes(tables[off..off + 2].try_into().unwrap());
            let sp = u16::from_le_bytes(tables[off + 2..off + 4].try_into().unwrap());
            off += 4;
            if sp != 0 {
                seq_blob_off = Some(sp as usize);
            }
        }
        let seq_off = seq_blob_off.expect("a method has sequence points");

        // The blob is length-prefixed; decode the sequence-point records.
        let mut p = seq_off;
        let len = read_u(&blob, &mut p) as usize;
        let end = p + len;
        assert_eq!(read_u(&blob, &mut p), 0, "local signature rid is 0");

        let mut decoded: Vec<(u32, Option<u32>)> = Vec::new();
        let mut il = 0u32;
        let mut start_line = 0i64;
        let mut first = true;
        while p < end {
            let d_il = read_u(&blob, &mut p);
            il = if first { d_il } else { il + d_il };
            let d_lines = read_u(&blob, &mut p);
            let hidden = if d_lines == 0 {
                read_u(&blob, &mut p) == 0 // delta columns; both deltas zero = hidden
            } else {
                read_i(&blob, &mut p); // delta columns (signed)
                false
            };
            if hidden {
                decoded.push((il, None));
            } else {
                if first {
                    start_line = read_u(&blob, &mut p) as i64;
                    read_u(&blob, &mut p); // start column
                } else {
                    start_line += read_i(&blob, &mut p) as i64;
                    read_i(&blob, &mut p); // delta start column
                }
                decoded.push((il, Some(start_line as u32)));
            }
            first = false;
        }

        assert_eq!(
            decoded,
            vec![(0, Some(10)), (1, None), (2, Some(11))],
            "sequence points decode to the emitted IL offsets and lines"
        );
    }

    #[test]
    fn no_debug_info_emits_no_pdb() {
        let mut module = Module::new("Plain", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "Plain",
            "Program",
            Some(object),
        ));
        program.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(|e| {
                    e.ret();
                }),
            ),
        );

        let out = module
            .write_with_debug(WriterOptions::default().emit_pdb("Plain.pdb"))
            .expect("write with debug");
        assert!(out.pdb.is_none(), "no debug info means no PDB");
        // And the PE is byte-identical to a plain write.
        assert_eq!(out.pe, module.write().unwrap());
    }

    #[test]
    fn local_scope_declares_the_methoddef_reference_and_names_the_local() {
        let mut module = Module::new("Scoped", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "Scoped",
            "Program",
            Some(object),
        ));
        program.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(|e| {
                    let start = e.label();
                    let end = e.label();
                    e.mark(start);
                    e.ldc_i4(0).stloc(0);
                    e.mark(end);
                    e.ret();
                    e.local_scope(
                        start,
                        end,
                        vec![LocalVariable {
                            index: 0,
                            name: "answer".into(),
                        }],
                    );
                }),
            ),
        );

        let out = module
            .write_with_debug(WriterOptions::default().emit_pdb("Scoped.pdb"))
            .expect("write with debug");
        let pdb = out.pdb.expect("a PDB was emitted");
        let streams = parse_streams(&pdb);
        let find = |name: &str| streams.iter().find(|(n, _)| n == name).unwrap().1.clone();

        // #Pdb declares the MethodDef type-system table (referenced by
        // LocalScope.Method) plus its row count — 20-byte id + 4 entry-point + 8
        // bitvector + 4 row-count = 36 bytes.
        let pdb_stream = find("#Pdb");
        assert_eq!(pdb_stream.len(), 36, "one referenced table row-count");
        let referenced = u64::from_le_bytes(pdb_stream[24..32].try_into().unwrap());
        assert_eq!(referenced, 1 << METHOD_DEF, "MethodDef is referenced");
        assert!(
            u32::from_le_bytes(pdb_stream[32..36].try_into().unwrap()) >= 1,
            "MethodDef row count declared"
        );

        // The LocalScope and LocalVariable tables are present and sorted.
        let tables = find("#~");
        let valid = u64::from_le_bytes(tables[8..16].try_into().unwrap());
        let sorted = u64::from_le_bytes(tables[16..24].try_into().unwrap());
        assert_ne!(valid & (1 << LOCAL_SCOPE), 0, "LocalScope present");
        assert_ne!(valid & (1 << LOCAL_VARIABLE), 0, "LocalVariable present");
        assert_ne!(sorted & (1 << LOCAL_SCOPE), 0, "LocalScope marked sorted");

        // The local's name lives in #Strings.
        let strings = find("#Strings");
        assert!(
            strings.windows(6).any(|w| w == b"answer"),
            "the local's name is in #Strings"
        );
    }

    /// The debug entry's file pointer is filled in after the image (and its
    /// checksum) is serialized; both must describe the final bytes.
    #[test]
    fn debug_file_pointer_and_checksum_match_the_final_image() {
        use crate::io::PEFile;
        use pewter::pe::definition::pe_checksum;

        let checksum_offset =
            |image: &[u8]| u32::from_le_bytes(image[0x3C..0x40].try_into().unwrap()) as usize + 88;
        let mut base = module_with_body(|e| {
            e.ret();
        })
        .write()
        .unwrap();
        // The writer keeps a checksum up to date only if the image had one.
        let at = checksum_offset(&base);
        base[at] = 1;
        let module = Module::from_bytes(&base).unwrap();
        for method in module.all_methods() {
            method.get_mut().body = Some(Emitter::build(|e| {
                e.set_document(Document::new("Points.cs"));
                e.hidden_sequence_point().ret();
            }));
        }

        let image = module
            .write_with_debug(WriterOptions::default().emit_pdb("Points.pdb"))
            .unwrap()
            .pe;
        let file = PEFile::parse(&image).unwrap();
        let directory = file
            .optional_header
            .as_ref()
            .unwrap()
            .data_directories
            .debug;
        let entry = file.rva_to_offset(directory.virtual_address).unwrap();
        let pointer = u32::from_le_bytes(image[entry + 24..entry + 28].try_into().unwrap());
        assert!(image[pointer as usize..].starts_with(b"RSDS"));

        let at = checksum_offset(&image);
        let stored = u32::from_le_bytes(image[at..at + 4].try_into().unwrap());
        assert_ne!(stored, 0);
        assert_eq!(stored, pe_checksum(&image, at));
    }

    /// A module with one static method `M` whose body `build_body` emits.
    fn module_with_body(build_body: impl FnOnce(&mut Emitter)) -> Module {
        let mut module = Module::new("Points", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "Points",
            "Program",
            Some(object),
        ));
        program.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![]))
                .with_body(Emitter::build(build_body)),
        );
        module
    }

    fn line(number: u32) -> SourceSpan {
        SourceSpan {
            start_line: number,
            start_column: 1,
            end_line: number,
            end_column: 2,
        }
    }

    #[test]
    fn points_at_one_il_offset_collapse_to_the_last() {
        let module = module_with_body(|e| {
            e.set_document(Document::new("Program.cs"));
            e.sequence_point(line(10));
            e.sequence_point(line(11)).ldc_i4(1); // both at IL 0
            e.pop();
            e.sequence_point(line(12)).ret();
        });
        let out = module
            .write_with_debug(WriterOptions::default().emit_pdb("Points.pdb"))
            .unwrap();
        let reloaded =
            Module::from_bytes_with_pdb(&out.pe, &out.pdb.unwrap(), Default::default()).unwrap();
        let method = reloaded
            .all_methods()
            .into_iter()
            .find(|m| m.get().name == "M")
            .unwrap();
        let method = method.get();
        let debug = method.body.as_ref().unwrap().debug.as_ref().unwrap();
        let points: Vec<(usize, u32)> = debug
            .sequence_points
            .iter()
            .map(|p| (p.instruction, p.span.unwrap().start_line))
            .collect();
        assert_eq!(points, [(0, 11), (2, 12)]);
        assert_eq!(debug.document.as_ref().unwrap().name, "Program.cs");
    }

    #[test]
    fn a_span_ending_before_it_starts_is_an_error() {
        let module = module_with_body(|e| {
            e.set_document(Document::new("Program.cs"));
            e.sequence_point(SourceSpan {
                start_line: 5,
                start_column: 1,
                end_line: 4,
                end_column: 2,
            })
            .ret();
        });
        assert!(module
            .write_with_debug(WriterOptions::default().emit_pdb("Points.pdb"))
            .is_err());
    }

    #[test]
    fn sequence_points_without_a_document_are_an_error() {
        let module = module_with_body(|e| {
            e.sequence_point(line(3)).ret();
        });
        assert!(module
            .write_with_debug(WriterOptions::default().emit_pdb("Points.pdb"))
            .is_err());
    }
}
