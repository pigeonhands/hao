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

use hao::dotnet::il::LocalVariable;
use hao::dotnet::WriterOptions;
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

/// A PDB is produced when a method carries debug info, and the PE bytes match a
/// plain write (the debug info never leaks into the PE).
#[test]
fn pdb_is_emitted_for_debug_info() {
    let module = module_with_debug_info();
    let out = module
        .write_with_debug(WriterOptions::default().emit_pdb("Demo.pdb"))
        .expect("write with debug");
    assert!(out.pdb.is_some(), "a PDB was emitted");
    assert_eq!(
        out.pe,
        module.write().unwrap(),
        "PE is unchanged by emit_pdb"
    );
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
