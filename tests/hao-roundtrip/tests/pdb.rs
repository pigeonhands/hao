//! Portable-PDB writer cross-check: hao emits a standalone `.pdb` for a module's
//! debug info, and Microsoft's `System.Reflection.Metadata` (the reference
//! Portable-PDB reader) reads back exactly the documents and sequence points hao
//! intended.
//!
//! [`pdb_is_emitted_for_debug_info`] runs on a plain offline `cargo test`.
//! [`pdb_matches_srm`] needs the dotnet SDK, so it is `#[ignore]`d — it is the
//! independent oracle that hao's PDB bytes are spec-correct, not merely
//! self-consistent.

use std::path::PathBuf;

use hao::dotnet::il::{LocalVariable, MethodDebug};
use hao::dotnet::{MethodTableOffset, PortablePdb, WriterOptions};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_roundtrip::oracle;

/// A tiny `static void Demo.Program.M()` whose body carries a document and three
/// sequence points (a real point, a hidden point, a real point) on consecutive
/// one-byte instructions, so the IL offsets are a known 0, 1, 2.
fn module_with_debug_info() -> Module {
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
                let start = e.label();
                let end = e.label();
                e.mark(start);
                e.sequence_point(span(10)).ldc_i4(1); // IL offset 0
                e.hidden_sequence_point().pop(); // IL offset 1
                e.sequence_point(span(11)).ret(); // IL offset 2
                e.mark(end); // IL offset 3 (code size)
                e.local_scope(
                    start,
                    end,
                    vec![LocalVariable {
                        index: 0,
                        name: "x".into(),
                    }],
                );
            }),
        ),
    );
    module
}

/// A PDB is produced when a method carries debug info, and the PE gains a
/// CodeView debug link (a plain write has none).
#[test]
fn pdb_is_emitted_for_debug_info() {
    let module = module_with_debug_info();
    let out = module
        .write_with_debug(WriterOptions::default().emit_pdb("Demo.pdb"))
        .expect("write with debug");
    assert!(out.pdb.is_some(), "a PDB was emitted");

    let plain = module.write().unwrap();
    assert!(
        hao::io::PEFile::parse(&plain)
            .unwrap()
            .read_codeview()
            .unwrap()
            .is_none(),
        "a plain write has no debug link"
    );
    assert!(
        hao::io::PEFile::parse(&out.pe)
            .unwrap()
            .read_codeview()
            .unwrap()
            .is_some(),
        "emit_pdb adds a CodeView debug link"
    );
}

/// hao reads back its own emitted PDB: the id, the documents, the method's
/// sequence-point row, and the local scope with its named local. The scope's
/// `Method` column resolves to MethodDef rid 1, which only works if the
/// reference was sized from the referenced MethodDef count seeded out of the
/// `#Pdb` stream — the standalone-container plumbing this stage adds.
#[test]
fn hao_reads_back_the_pdb_it_wrote() {
    let module = module_with_debug_info();
    let out = module
        .write_with_debug(WriterOptions::default().emit_pdb("Demo.pdb"))
        .expect("write with debug");
    let pdb_bytes = out.pdb.expect("a PDB was emitted");

    let pdb = PortablePdb::from_bytes(&pdb_bytes).expect("parse the emitted PDB");

    assert_eq!(pdb.id(), read_pdb_id(&pdb_bytes), "same 20-byte id");
    assert_eq!(pdb.entry_point(), 0, "a DLL has no entry point");
    assert_eq!(pdb.documents().len(), 1, "one source document");

    // One method (M), with a non-empty sequence-points blob in document #1.
    let methods = pdb.method_debug_information();
    assert_eq!(methods.len(), 1);
    assert_ne!(methods[0].sequence_points.0, 0, "M has sequence points");
    assert_eq!(methods[0].document.0, 1, "points are in document #1");

    // One local scope over MethodDef rid 1 (the only method).
    let scopes = pdb.local_scopes();
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0].method, MethodTableOffset::new(1));
    assert_eq!((scopes[0].start_offset, scopes[0].length), (0, 3));

    // The local's slot and name read back through the #Strings heap.
    let locals = pdb.local_variables();
    assert_eq!(locals.len(), 1);
    assert_eq!(locals[0].index, 0);
    assert_eq!(pdb.strings().read_string(locals[0].name.0).unwrap(), "x");
}

/// The debug info of the (single) method that carries any.
fn method_debug(module: &Module) -> MethodDebug {
    module
        .all_methods()
        .into_iter()
        .find_map(|m| m.get().body.as_ref().and_then(|b| b.debug.clone()))
        .expect("a method with debug info")
}

/// The full debug round-trip: write a module's debug info to a PDB, read the PE
/// back with the PDB attached, and the reconstructed `MethodDebug` equals the
/// original model — documents, sequence points (spans and the hidden point),
/// the local scope, and the named local, all keyed by instruction index again.
#[test]
fn debug_info_round_trips_through_a_pdb() {
    let module = module_with_debug_info();
    let original = method_debug(&module);

    let out = module
        .write_with_debug(WriterOptions::default().emit_pdb("Demo.pdb"))
        .expect("write with debug");

    let reloaded = Module::from_bytes_with_pdb(
        &out.pe,
        &out.pdb.expect("a PDB was emitted"),
        ModuleLoadOptions::default(),
    )
    .expect("load the PE with its PDB");

    assert_eq!(
        method_debug(&reloaded),
        original,
        "the reloaded debug info matches what was emitted"
    );
}

/// The 20-byte Portable-PDB id stored in the `#Pdb` stream.
fn read_pdb_id(pdb: &[u8]) -> [u8; 20] {
    let version_len = u32::from_le_bytes(pdb[12..16].try_into().unwrap()) as usize;
    let mut off = 16 + version_len + 2; // skip version + flags
    let count = u16::from_le_bytes(pdb[off..off + 2].try_into().unwrap()) as usize;
    off += 2;
    for _ in 0..count {
        let s_off = u32::from_le_bytes(pdb[off..off + 4].try_into().unwrap()) as usize;
        off += 8; // offset + size
        let name_start = off;
        while pdb[off] != 0 {
            off += 1;
        }
        let name = std::str::from_utf8(&pdb[name_start..off])
            .unwrap()
            .to_string();
        off = name_start + ((name.len() + 1 + 3) & !3);
        if name == "#Pdb" {
            return pdb[s_off..s_off + 20].try_into().unwrap();
        }
    }
    panic!("#Pdb stream not found");
}

/// The PE's debug directory names the emitted `.pdb` with a CodeView RSDS entry
/// whose id matches the PDB's own id — the pairing a debugger loads it by.
#[test]
fn pe_debug_directory_links_the_pdb() {
    let module = module_with_debug_info();
    let out = module
        .write_with_debug(WriterOptions::default().emit_pdb("Demo.pdb"))
        .expect("write with debug");
    let pe = out.pe;
    let id = read_pdb_id(&out.pdb.expect("a PDB was emitted"));

    let file = hao::io::PEFile::parse(&pe).expect("parse the written PE");
    let codeview = file
        .read_codeview()
        .expect("read the debug directory")
        .expect("a CodeView RSDS entry");
    assert_eq!(codeview.path, "Demo.pdb", "entry names the PDB");
    assert_eq!(codeview.age, 1);
    assert_eq!(
        codeview.guid.as_slice(),
        &id[0..16],
        "RSDS GUID is the PDB id's first 16 bytes"
    );

    let entries = file.read_debug_directory().expect("debug entries");
    assert_eq!(entries.len(), 1, "one debug entry");
    assert!(
        entries[0].is_portable_pdb(),
        "the entry is marked as naming a Portable PDB"
    );
    assert_eq!(
        entries[0].time_date_stamp,
        u32::from_le_bytes(id[16..20].try_into().unwrap()),
        "entry timestamp is the PDB id's trailing stamp"
    );
    assert_eq!(
        &entries[0].data[0..4],
        b"RSDS",
        "entry points at the RSDS blob"
    );

    // The debug directory didn't corrupt the image: it still loads as a module.
    Module::from_bytes(&pe).expect("the written PE still loads as a .NET module");
}

/// SRM reads back the documents and sequence points hao wrote. This is the
/// authoritative check that hao's Portable PDB is spec-correct.
#[test]
#[ignore = "needs the dotnet SDK; run explicitly with --ignored"]
fn pdb_matches_srm() {
    let scratch = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("pdbdump");
    let module = module_with_debug_info();
    let out = module
        .write_with_debug(WriterOptions::default().emit_pdb("Demo.pdb"))
        .expect("write with debug");
    let pdb = out.pdb.expect("a PDB was emitted");

    let Some(dump) = oracle::pdbdump(&pdb, &scratch) else {
        eprintln!("dotnet/srmdump unavailable; skipping");
        return;
    };

    assert_eq!(dump.documents, vec!["Program.cs".to_string()]);

    let method = dump
        .methods
        .iter()
        .find(|m| !m.sequence_points.is_empty())
        .expect("a method with sequence points");
    assert_eq!(method.document, "Program.cs");

    let got: Vec<(u32, bool, u32)> = method
        .sequence_points
        .iter()
        .map(|p| (p.offset, p.hidden, p.start_line))
        .collect();
    assert_eq!(
        got,
        vec![(0, false, 10), (1, true, 0), (2, false, 11)],
        "SRM reads the IL offsets and lines hao emitted"
    );

    assert_eq!(method.scopes.len(), 1, "one local scope");
    let scope = &method.scopes[0];
    assert_eq!(
        (scope.start_offset, scope.length),
        (0, 3),
        "scope covers the whole method body"
    );
    assert_eq!(
        scope.variables,
        vec![oracle::PdbLocal {
            index: 0,
            name: "x".to_string(),
        }],
        "SRM reads the local's slot and name hao emitted"
    );
}

/// SRM pairs the written PE's CodeView debug entry to the standalone PDB — the
/// match a .NET debugger makes to load the PDB for the image.
#[test]
#[ignore = "needs the dotnet SDK; run explicitly with --ignored"]
fn pe_and_pdb_pair_in_srm() {
    let scratch = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("pelink");
    let module = module_with_debug_info();
    let out = module
        .write_with_debug(WriterOptions::default().emit_pdb("Demo.pdb"))
        .expect("write with debug");
    let pdb = out.pdb.expect("a PDB was emitted");

    let Some(link) = oracle::pelink(&out.pe, &pdb, &scratch) else {
        eprintln!("dotnet/srmdump unavailable; skipping");
        return;
    };

    assert_eq!(link.path, "Demo.pdb");
    assert_eq!(link.age, 1);
    assert_eq!(
        link.pe_id, link.pdb_id,
        "PE and PDB ids are the same 20 bytes"
    );
    assert!(link.matches, "SRM pairs the PE with its PDB");
    assert!(
        link.portable_code_view,
        "SRM sees the CodeView entry as naming a Portable PDB"
    );
}

/// A C# program with an `async` method and an iterator — the compiler emits a
/// StateMachineMethod row and several CustomDebugInformation rows for each. hao
/// reading that real `.pdb` must see exactly what SRM sees: the same documents,
/// the same (MoveNext → Kickoff) pairs, and the same CustomDebugInformation kind
/// GUIDs and payload lengths. This exercises the two debug tables on genuine
/// compiler output, not hao's own writer.
const ASYNC_SAMPLE: &str = r#"
using System.Threading.Tasks;
using System.Collections.Generic;

namespace Sample
{
    public class Widget
    {
        public async Task<int> AddAsync(int a, int b)
        {
            await Task.Yield();
            return a + b;
        }

        public IEnumerable<int> Count(int n)
        {
            for (int i = 0; i < n; i++)
            {
                yield return i;
            }
        }
    }
}
"#;

#[test]
#[ignore = "needs the dotnet SDK; run explicitly with --ignored"]
fn hao_reads_a_real_compiler_pdb_like_srm() {
    let scratch = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("realpdb");
    let Some((_pe, pdb)) = oracle::compile_csharp(ASYNC_SAMPLE, &scratch) else {
        eprintln!("dotnet SDK unavailable; skipping");
        return;
    };
    let Some(srm) = oracle::pdbdump(&pdb, &scratch) else {
        eprintln!("srmdump unavailable; skipping");
        return;
    };

    let pdb = PortablePdb::from_bytes(&pdb).expect("hao reads the compiler PDB");

    // Documents: hao resolves the same source paths SRM does.
    let mut hao_docs: Vec<String> = pdb
        .documents()
        .iter()
        .map(|d| pdb.document(d).expect("decode document").name)
        .collect();
    hao_docs.sort();
    assert_eq!(hao_docs, srm.documents, "documents match SRM");

    // StateMachineMethod: the async method and the iterator each produce a
    // (MoveNext, Kickoff) pair; hao reads the same RIDs SRM does.
    let mut hao_machines: Vec<(u32, u32)> = pdb
        .state_machine_methods()
        .iter()
        .map(|r| (r.move_next_method.0, r.kickoff_method.0))
        .collect();
    hao_machines.sort();
    let srm_machines: Vec<(u32, u32)> = srm
        .state_machine_methods
        .iter()
        .map(|m| (m.move_next, m.kickoff))
        .collect();
    assert!(
        !srm_machines.is_empty(),
        "the sample has async/iterator state machines"
    );
    assert_eq!(hao_machines, srm_machines, "state machines match SRM");

    // CustomDebugInformation: the kind GUID (on-disk bytes, hex) and payload
    // length of every row. Matching these proves hao sized the row and read its
    // #GUID/#Blob offsets correctly — a wrong coded-index width would shift them.
    let hex = |guid: [u8; 16]| guid.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let mut hao_cdi: Vec<(String, u32)> = pdb
        .custom_debug_information()
        .iter()
        .map(|row| {
            let info = pdb
                .custom_debug_info(row)
                .expect("decode custom debug info");
            (hex(info.kind.guid()), info.value.len() as u32)
        })
        .collect();
    hao_cdi.sort();
    let srm_cdi: Vec<(String, u32)> = srm
        .custom_debug_info
        .iter()
        .map(|c| (c.kind.clone(), c.value_length))
        .collect();
    assert!(
        !srm_cdi.is_empty(),
        "a real compiler PDB carries custom debug information"
    );
    assert_eq!(hao_cdi, srm_cdi, "custom debug info matches SRM");
}
