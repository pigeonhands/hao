//! The `#Pdb` stream header of an emitted Portable PDB: its id and entry point.

use hao::dotnet::il::{Document, Emitter, SourceSpan};
use hao::dotnet::WriterOptions;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// A module whose `Main` carries one sequence point on `line`.
fn module_with_line(line: u32, set_entry_point: bool) -> Module {
    let mut module = Module::new("Demo", ModuleKind::Console, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Demo",
        "Program",
        Some(object),
    ));
    let main = program.add_method(
        Method::public_static("Main", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.set_document(Document::new("Program.cs"));
                e.sequence_point(SourceSpan {
                    start_line: line,
                    start_column: 1,
                    end_line: line,
                    end_column: 2,
                })
                .ret();
            }),
        ),
    );
    if set_entry_point {
        module.entry_point = Some(main);
    }
    module
}

/// The `#Pdb` stream of a Portable PDB (its first stream).
fn pdb_stream(pdb: &[u8]) -> Vec<u8> {
    let u32_at = |at: usize| u32::from_le_bytes(pdb[at..at + 4].try_into().unwrap()) as usize;
    let version_len = u32_at(12);
    let directory = 16 + version_len + 4;
    let (offset, size) = (u32_at(directory), u32_at(directory + 4));
    assert_eq!(&pdb[directory + 8..directory + 13], b"#Pdb\0");
    pdb[offset..offset + size].to_vec()
}

fn write_pdb(module: &Module) -> Vec<u8> {
    module
        .write_with_debug(WriterOptions::default().emit_pdb("Demo.pdb"))
        .unwrap()
        .pdb
        .expect("a PDB was emitted")
}

#[test]
fn pdb_records_the_entry_point() {
    let pdb = pdb_stream(&write_pdb(&module_with_line(10, true)));
    let entry_point = u32::from_le_bytes(pdb[20..24].try_into().unwrap());
    assert_eq!(
        entry_point >> 24,
        0x06,
        "a MethodDef token: {entry_point:#x}"
    );
    assert_ne!(entry_point & 0x00FF_FFFF, 0);
}

#[test]
fn pdb_without_an_entry_point_records_zero() {
    let pdb = pdb_stream(&write_pdb(&module_with_line(10, false)));
    assert_eq!(&pdb[20..24], &[0; 4]);
}

/// Two PDBs differing only in heap content (a sequence point's line lives in
/// `#Blob`) are different PDBs and must not share an id, or a debugger would
/// accept a stale one.
#[test]
fn pdb_id_covers_the_heaps() {
    let first = pdb_stream(&write_pdb(&module_with_line(10, true)));
    let second = pdb_stream(&write_pdb(&module_with_line(20, true)));
    assert_ne!(first[..20], second[..20], "the PDB ids must differ");
}
