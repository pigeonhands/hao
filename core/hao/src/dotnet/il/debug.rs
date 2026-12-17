//! Debug information for a method body — the model a Portable PDB is written
//! from.
//!
//! A [`MethodDebug`] hangs off a [`MethodBody`](super::MethodBody) and names the
//! source [`Document`], the [`SequencePoint`]s that map IL to source lines, and
//! the [`LocalScope`]s that give local variables their names. Everything is keyed
//! by **instruction index** (into [`MethodBody::instructions`](super::MethodBody::instructions)),
//! not a byte offset: the writer turns each index into the real IL offset when it
//! encodes the body, so edits that move code keep their debug info attached.
//!
//! The same model is populated when reading a PDB back (see
//! [`Module::attach_pdb`](crate::Module::attach_pdb)).

/// Source-language GUIDs defined for Portable PDBs (the `Document` language
/// column). `Other` carries a raw GUID for languages not called out here.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum DocumentLanguage {
    /// C#.
    CSharp,
    /// F#.
    FSharp,
    /// Visual Basic.
    VisualBasic,
    /// A raw 16-byte language GUID (little-endian, as stored).
    Other([u8; 16]),
}

impl DocumentLanguage {
    /// The 16-byte GUID for this language, in the on-disk little-endian layout.
    pub fn guid(&self) -> [u8; 16] {
        match self {
            // 3f5162f8-07c6-11d3-9053-00c04fa302a1
            DocumentLanguage::CSharp => [
                0xf8, 0x62, 0x51, 0x3f, 0xc6, 0x07, 0xd3, 0x11, 0x90, 0x53, 0x00, 0xc0, 0x4f, 0xa3,
                0x02, 0xa1,
            ],
            // ab4c1bba-0c04-11d3-9053-00c04fa302a1
            DocumentLanguage::FSharp => [
                0xba, 0x1b, 0x4c, 0xab, 0x04, 0x0c, 0xd3, 0x11, 0x90, 0x53, 0x00, 0xc0, 0x4f, 0xa3,
                0x02, 0xa1,
            ],
            // 3a12d0b8-c26c-11d0-b442-00a0244a1dd2
            DocumentLanguage::VisualBasic => [
                0xb8, 0xd0, 0x12, 0x3a, 0x6c, 0xc2, 0xd0, 0x11, 0xb4, 0x42, 0x00, 0xa0, 0x24, 0x4a,
                0x1d, 0xd2,
            ],
            DocumentLanguage::Other(guid) => *guid,
        }
    }

    /// The language a 16-byte GUID names (on-disk little-endian layout), or
    /// [`Other`](Self::Other) for one not called out here. Inverse of
    /// [`guid`](Self::guid).
    pub fn from_guid(guid: [u8; 16]) -> Self {
        for known in [
            DocumentLanguage::CSharp,
            DocumentLanguage::FSharp,
            DocumentLanguage::VisualBasic,
        ] {
            if known.guid() == guid {
                return known;
            }
        }
        DocumentLanguage::Other(guid)
    }
}

/// The hash algorithm a [`DocumentHash`] uses (the `Document` hash-algorithm
/// GUID). `Other` carries a raw GUID.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum HashAlgorithm {
    /// SHA-1.
    Sha1,
    /// SHA-256.
    Sha256,
    /// A raw 16-byte algorithm GUID (little-endian, as stored).
    Other([u8; 16]),
}

impl HashAlgorithm {
    /// The 16-byte GUID for this algorithm, in the on-disk little-endian layout.
    pub fn guid(&self) -> [u8; 16] {
        match self {
            // ff1816ec-aa5e-4d10-87f7-6f4963833460
            HashAlgorithm::Sha1 => [
                0xec, 0x16, 0x18, 0xff, 0x5e, 0xaa, 0x10, 0x4d, 0x87, 0xf7, 0x6f, 0x49, 0x63, 0x83,
                0x34, 0x60,
            ],
            // 8829d00f-11b8-4213-878b-770e8597ac16
            HashAlgorithm::Sha256 => [
                0x0f, 0xd0, 0x29, 0x88, 0xb8, 0x11, 0x13, 0x42, 0x87, 0x8b, 0x77, 0x0e, 0x85, 0x97,
                0xac, 0x16,
            ],
            HashAlgorithm::Other(guid) => *guid,
        }
    }

    /// The algorithm a 16-byte GUID names (on-disk little-endian layout), or
    /// [`Other`](Self::Other) for one not called out here. Inverse of
    /// [`guid`](Self::guid).
    pub fn from_guid(guid: [u8; 16]) -> Self {
        for known in [HashAlgorithm::Sha1, HashAlgorithm::Sha256] {
            if known.guid() == guid {
                return known;
            }
        }
        HashAlgorithm::Other(guid)
    }
}

/// A source-file content hash stored in the `Document` table.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct DocumentHash {
    /// The algorithm the hash was computed with.
    pub algorithm: HashAlgorithm,
    /// The raw hash bytes.
    pub hash: Vec<u8>,
}

/// A source file a method's code came from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Document {
    /// The file path, as the debugger should display and resolve it.
    pub name: String,
    /// The source language.
    pub language: DocumentLanguage,
    /// The content hash, if known; `None` omits it (the debugger then can't
    /// check the source matches).
    pub hash: Option<DocumentHash>,
}

impl Document {
    /// A C# document with just a path (no hash).
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            language: DocumentLanguage::CSharp,
            hash: None,
        }
    }
}

/// A span of source text: 1-based start line/column to end line/column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct SourceSpan {
    /// 1-based first line.
    pub start_line: u32,
    /// 1-based first column.
    pub start_column: u16,
    /// 1-based last line.
    pub end_line: u32,
    /// 1-based column just past the end.
    pub end_column: u16,
}

/// Maps an IL location to source text. Attached at an instruction index; the
/// writer resolves that to an IL byte offset. A `lines`-less point is a *hidden*
/// sequence point (the debugger steps over it with no source line).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct SequencePoint {
    /// Index into [`MethodBody::instructions`](super::MethodBody::instructions)
    /// this point sits at.
    pub instruction: usize,
    /// The source span, or `None` for a hidden point.
    pub span: Option<SourceSpan>,
}

impl SequencePoint {
    /// A point at `instruction` covering `span`.
    pub fn new(instruction: usize, span: SourceSpan) -> Self {
        Self {
            instruction,
            span: Some(span),
        }
    }

    /// A hidden point at `instruction` (no source line).
    pub fn hidden(instruction: usize) -> Self {
        Self {
            instruction,
            span: None,
        }
    }
}

/// A named local variable: its slot (`ldloc`/`stloc` index) and the name a
/// debugger shows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct LocalVariable {
    /// The slot index into [`MethodBody::locals`](super::MethodBody::locals).
    pub index: u16,
    /// The name a debugger shows for the local.
    pub name: String,
}

/// An IL range over which a set of locals are in scope. Keyed by instruction
/// index; `start` is inclusive, `end` exclusive (the writer resolves both to IL
/// offsets).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct LocalScope {
    /// Instruction index the scope starts at (inclusive).
    pub start: usize,
    /// Instruction index the scope ends at (exclusive).
    pub end: usize,
    /// The locals named within the scope.
    pub locals: Vec<LocalVariable>,
}

/// Debug information for one method body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MethodDebug {
    /// The method's source document. A method spanning multiple files is not
    /// modelled; the first document wins.
    pub document: Option<Document>,
    /// Sequence points in IL order.
    pub sequence_points: Vec<SequencePoint>,
    /// Local-variable name scopes.
    pub scopes: Vec<LocalScope>,
}

impl MethodDebug {
    /// Whether there is nothing to write (no points and no scopes). The writer
    /// emits no `MethodDebugInformation` row for an empty one.
    pub fn is_empty(&self) -> bool {
        self.sequence_points.is_empty() && self.scopes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::il::{instruction_offsets, Emitter, Instruction, OpCode};

    fn span(line: u32) -> SourceSpan {
        SourceSpan {
            start_line: line,
            start_column: 1,
            end_line: line,
            end_column: 2,
        }
    }

    #[test]
    fn emitter_records_points_at_the_next_instruction() {
        let body = Emitter::build(|e| {
            e.set_document(Document::new("Program.cs"));
            e.sequence_point(span(10)).ldc_i4(1); // instruction 0
            e.hidden_sequence_point().pop(); // instruction 1
            e.sequence_point(span(11)).ret(); // instruction 2
        });

        let debug = body.debug.expect("debug info recorded");
        assert_eq!(debug.document.as_ref().unwrap().name, "Program.cs");
        let points: Vec<(usize, Option<u32>)> = debug
            .sequence_points
            .iter()
            .map(|p| (p.instruction, p.span.map(|s| s.start_line)))
            .collect();
        assert_eq!(points, [(0, Some(10)), (1, None), (2, Some(11))]);
    }

    #[test]
    fn emitter_resolves_scope_labels_to_instruction_indices() {
        let body = Emitter::build(|e| {
            let start = e.label();
            let end = e.label();
            e.mark(start);
            e.ldc_i4(0).stloc(0); // instructions 0, 1
            e.mark(end);
            e.ret();
            e.local_scope(
                start,
                end,
                vec![LocalVariable {
                    index: 0,
                    name: "x".into(),
                }],
            );
        });

        let scope = &body.debug.unwrap().scopes[0];
        assert_eq!((scope.start, scope.end), (0, 2));
        assert_eq!(scope.locals[0].name, "x");
    }

    #[test]
    fn a_body_with_no_debug_calls_has_none() {
        let body = Emitter::build(|e| {
            e.ldc_i4(1).ret();
        });
        assert!(body.debug.is_none());
    }

    #[test]
    fn editing_the_body_keeps_points_on_their_instructions() {
        let mut body = Emitter::build(|e| {
            e.set_document(Document::new("a.cs"));
            e.sequence_point(span(1)).ldc_i4(7); // instruction 0
            e.sequence_point(span(2)).ret(); // instruction 1
        });

        // Prepend a nop: both points should shift by one.
        body.prefix([Instruction::simple(OpCode::Nop)]);
        let indices: Vec<usize> = body
            .debug
            .as_ref()
            .unwrap()
            .sequence_points
            .iter()
            .map(|p| p.instruction)
            .collect();
        assert_eq!(indices, [1, 2]);
    }

    #[test]
    fn instruction_index_maps_to_a_byte_offset() {
        // The handle a PDB writer resolves against: index → IL byte offset.
        let body = Emitter::build(|e| {
            e.sequence_point(span(1)).ldc_i4(1); // ldc.i4.1 — 1 byte at offset 0
            e.sequence_point(span(2)).ret(); // ret — at offset 1
        });
        let offsets = instruction_offsets(&body.instructions);
        let points = &body.debug.unwrap().sequence_points;
        assert_eq!(offsets[points[0].instruction], 0);
        assert_eq!(offsets[points[1].instruction], 1);
    }
}
