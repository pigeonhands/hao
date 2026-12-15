//! The opt-in metadata tricks (unsorted tables, decoy stream) wired through
//! the obfuscator's write path.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::Obfuscator;

/// A small module with a type and a method, so the written image has real
/// metadata tables and heaps to perturb.
fn sample() -> Module {
    let mut module = Module::new("Sample", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "Widget",
        Some(object),
    ));
    ty.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static,
            "Noop",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ret();
        })),
    );
    module
}

#[test]
fn metadata_tricks_change_the_output_but_still_parse() {
    let module = sample();

    let plain = Obfuscator::new().write(&module).expect("plain write");
    let unsorted = Obfuscator::new()
        .with_unsorted_tables()
        .write(&module)
        .expect("unsorted write");
    let decoy = Obfuscator::new()
        .with_decoy_stream()
        .write(&module)
        .expect("decoy write");
    let both = Obfuscator::new()
        .with_unsorted_tables()
        .with_decoy_stream()
        .write(&module)
        .expect("both write");

    // Each trick changes the written metadata.
    assert_ne!(plain, unsorted, "unsorted tables change the output");
    assert_ne!(plain, decoy, "the decoy stream changes the output");
    assert_ne!(plain, both);
    assert_ne!(unsorted, decoy);

    // All of them still parse, and the type survives.
    for (label, bytes) in [
        ("plain", &plain),
        ("unsorted", &unsorted),
        ("decoy", &decoy),
        ("both", &both),
    ] {
        let reloaded =
            Module::from_bytes(bytes).unwrap_or_else(|e| panic!("{label} must reload: {e}"));
        assert!(
            reloaded.find_type(("App", "Widget")).is_some(),
            "{label}: the type survives the round-trip"
        );
    }
}
