//! Re-reading bodies and attaching a PDB key methods and token targets by the
//! row each entry was loaded from, not by its mutable public `rid`.

use hao::dotnet::{
    il::{Document, SourceSpan},
    MetadataEdit, MethodPtrTableRow, MethodTableOffset, WriterHook, WriterOptions,
};
use hao::prelude::{well_known::SystemType, *};

/// A module with `NS.Calls::Target` (returns 1) and `NS.Calls::Caller`
/// (calls `Target`), each with one sequence point.
fn calls_module() -> Module {
    let mut module = Module::new("Reload", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "Calls",
        Some(object),
    ));
    let int_sig = MethodSig::new_static(TypeSig::INT32, vec![]);
    let target = ty.add_method(Method::public_static("Target", int_sig.clone()).with_body(
        Emitter::build(|e| {
            e.set_document(Document::new("Target.cs"));
            e.sequence_point(line(1)).ldc_i4(1).ret();
        }),
    ));
    ty.add_method(
        Method::public_static("Caller", int_sig).with_body(Emitter::build(|e| {
            e.set_document(Document::new("Caller.cs"));
            e.sequence_point(line(2)).call(target.clone()).ret();
        })),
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

fn method(module: &Module, name: &str) -> Entry<Method> {
    module
        .find_type(("NS", "Calls"))
        .unwrap()
        .get()
        .find_method(name)
        .unwrap()
}

fn call_target(method: &Entry<Method>) -> Entry<Method> {
    let body = method.get().body.clone().unwrap();
    let call = body
        .instructions
        .iter()
        .find(|i| i.opcode == OpCode::Call)
        .expect("a call");
    match &call.operand {
        Operand::Token(MemberToken::Method(m)) => m.clone(),
        other => panic!("unexpected operand {other:?}"),
    }
}

#[test]
fn reload_ignores_rids_changed_after_loading() {
    let bytes = calls_module().write().unwrap();
    let loaded = Module::from_bytes_with_options(
        &bytes,
        ModuleLoadOptions::default().with_skip_method_bodies(true),
    )
    .unwrap();
    let target = method(&loaded, "Target");
    let caller = method(&loaded, "Caller");
    // Swap the public rids: the rows they were loaded from are unchanged.
    let (target_rid, caller_rid) = (target.rid(), caller.rid());
    target.set_rid(caller_rid);
    caller.set_rid(target_rid);

    assert!(loaded.load_body(&caller).unwrap());
    assert!(caller.get().body.as_ref().unwrap().instructions[0].opcode == OpCode::Call);
    assert!(call_target(&caller).ptr_eq(&target));
    assert!(target.get().body.is_none(), "only the caller was read");

    assert_eq!(loaded.load_all_bodies().unwrap(), 1);
    assert_eq!(
        target.get().body.as_ref().unwrap().instructions[0].opcode,
        OpCode::Ldc_I4_1
    );
}

#[test]
fn reload_ignores_foreign_entries_with_colliding_rids() {
    let bytes = calls_module().write().unwrap();
    let mut loaded = Module::from_bytes(&bytes).unwrap();
    let mut other = Module::from_bytes(&bytes).unwrap();
    let target = method(&loaded, "Target");
    let caller = method(&loaded, "Caller");

    // Move a type with the same rids from another module in: its methods keep
    // their foreign rids, which collide with this module's own rows.
    let foreign = other.find_type(("NS", "Calls")).unwrap();
    other.types.retain(|t| !t.ptr_eq(&foreign));
    foreign.get_mut().name = "Foreign".into();
    loaded.types.push(foreign.clone());
    let foreign_target = foreign.get().find_method("Target").unwrap();
    assert_eq!(foreign_target.rid(), target.rid());

    assert!(loaded.load_body(&caller).unwrap());
    assert!(call_target(&caller).ptr_eq(&target));

    // A method this module never loaded has no row in its image.
    let foreign_caller = foreign.get().find_method("Caller").unwrap();
    assert!(!loaded.load_body(&foreign_caller).unwrap());
}

#[test]
fn attach_pdb_ignores_rids_changed_after_loading() {
    let out = calls_module()
        .write_with_debug(WriterOptions::default().emit_pdb("Reload.pdb"))
        .unwrap();
    let mut loaded = Module::from_bytes(&out.pe).unwrap();
    let target = method(&loaded, "Target");
    let caller = method(&loaded, "Caller");
    let (target_rid, caller_rid) = (target.rid(), caller.rid());
    target.set_rid(caller_rid);
    caller.set_rid(target_rid);

    loaded.attach_pdb(&out.pdb.unwrap()).unwrap();
    let document = |m: &Entry<Method>| {
        m.get()
            .body
            .as_ref()
            .unwrap()
            .debug
            .as_ref()
            .unwrap()
            .document
            .as_ref()
            .unwrap()
            .name
            .clone()
    };
    assert_eq!(document(&target), "Target.cs");
    assert_eq!(document(&caller), "Caller.cs");
}

/// Lists the MethodDef rows in reverse through a MethodPtr table, as
/// unoptimized metadata may.
struct ReversedMethodPtr;

impl WriterHook for ReversedMethodPtr {
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
        let methods = md.method_rows().len() as u32;
        *md.method_ptr_rows_mut() = (1..=methods)
            .rev()
            .map(|rid| MethodPtrTableRow {
                method: MethodTableOffset::new(rid),
            })
            .collect();
        Ok(())
    }
}

#[test]
fn reload_reads_each_method_from_its_own_row_behind_a_method_ptr_table() {
    let bytes = calls_module()
        .write_with_hook(&mut ReversedMethodPtr)
        .unwrap();
    let first_opcode = |m: &Entry<Method>| m.get().body.as_ref().unwrap().instructions[0].opcode;

    let eager = Module::from_bytes(&bytes).unwrap();
    assert_eq!(first_opcode(&method(&eager, "Target")), OpCode::Ldc_I4_1);
    assert_eq!(first_opcode(&method(&eager, "Caller")), OpCode::Call);

    let lazy = Module::from_bytes_with_options(
        &bytes,
        ModuleLoadOptions::default().with_skip_method_bodies(true),
    )
    .unwrap();
    let (target, caller) = (method(&lazy, "Target"), method(&lazy, "Caller"));
    assert!(lazy.load_body(&target).unwrap());
    assert_eq!(first_opcode(&target), OpCode::Ldc_I4_1);
    assert!(caller.get().body.is_none());
    assert_eq!(lazy.load_all_bodies().unwrap(), 1);
    assert_eq!(first_opcode(&caller), OpCode::Call);
    assert!(call_target(&caller).ptr_eq(&target));
}

#[test]
fn writing_keeps_bodies_that_were_never_read() {
    let bytes = calls_module().write().unwrap();
    let lazy = Module::from_bytes_with_options(
        &bytes,
        ModuleLoadOptions::default().with_skip_method_bodies(true),
    )
    .unwrap();
    assert!(lazy.load_body(&method(&lazy, "Caller")).unwrap());

    let rewritten = Module::from_bytes(&lazy.write().unwrap()).unwrap();
    let first_opcode = |name: &str| {
        let method = method(&rewritten, name);
        let opcode = method.get().body.as_ref().unwrap().instructions[0].opcode;
        opcode
    };
    assert_eq!(first_opcode("Target"), OpCode::Ldc_I4_1);
    assert_eq!(first_opcode("Caller"), OpCode::Call);
}

#[test]
fn writing_keeps_a_body_removed_after_all_bodies_were_read() {
    let bytes = calls_module().write().unwrap();
    let lazy = Module::from_bytes_with_options(
        &bytes,
        ModuleLoadOptions::default().with_skip_method_bodies(true),
    )
    .unwrap();
    assert_eq!(lazy.load_all_bodies().unwrap(), 2);
    method(&lazy, "Target").get_mut().body = None;

    let rewritten = Module::from_bytes(&lazy.write().unwrap()).unwrap();
    assert!(method(&rewritten, "Target").get().body.is_none());
    assert!(method(&rewritten, "Caller").get().body.is_some());
}
