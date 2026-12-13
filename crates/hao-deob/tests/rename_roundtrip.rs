//! Symbol-recovery round-trip: obfuscate a module with hao-obf's Rename
//! protection, feed the `symbols.map` it produces back through hao-deob's
//! [`rename_back`], and confirm the original type/method/field names return —
//! proving the reverse map is consistent with what the obfuscator writes.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_deob::{rename_back, SymbolMap};
use hao_obf::protections::rename::Rename;
use hao_obf::Obfuscator;

/// A module with one non-public (hence renamable) type carrying a static method
/// and a static field.
fn module_with_named_members() -> Module {
    let mut m = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = m.corlib_type(SystemType::Object).unwrap();
    // No visibility bit -> NotPublic -> eligible for renaming by default.
    let thing = m.add_type(TypeDef::new(
        TypeAttributes::Abstract | TypeAttributes::Sealed,
        "Secret",
        "Thing",
        Some(object),
    ));
    thing.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Compute",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ret();
        })),
    );
    thing.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Counter",
        FieldSig { ty: TypeSig::INT32 },
    ));
    m
}

fn find_type<'a>(module: &'a Module, namespace: &str, name: &str) -> Option<Entry<TypeDef>> {
    module
        .all_types()
        .into_iter()
        .find(|t| t.get().namespace == namespace && t.get().name == name)
}

#[test]
fn restores_names_from_symbols_map() {
    let mut module = module_with_named_members();
    let report = Obfuscator::new()
        .with_seed(7)
        .add_protection(Rename::default())
        .obfuscate_with(&mut module, &mut hao_obf::pipeline::NoProgress)
        .unwrap();

    let map_text = report.symbols_map();
    assert!(!map_text.is_empty(), "rename should have recorded symbols");

    // The originals are gone after obfuscation.
    assert!(find_type(&module, "Secret", "Thing").is_none());

    let map = SymbolMap::parse(&map_text);
    let restored = rename_back(&module, &map);
    assert!(
        restored >= 3,
        "type + method + field restored, got {restored}"
    );

    // The original names are back.
    let thing = find_type(&module, "Secret", "Thing").expect("type name restored");
    let td = thing.get();
    assert!(
        td.methods.iter().any(|m| m.get().name == "Compute"),
        "method name restored"
    );
    assert!(
        td.fields.iter().any(|f| f.get().name == "Counter"),
        "field name restored"
    );
}
