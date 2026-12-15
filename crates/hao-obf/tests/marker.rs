//! The marker attribute is off by default and, when opted in with
//! [`Obfuscator::with_marker`], is stamped, survives a write/reload round-trip,
//! and marking twice is a no-op. No external toolchain needed.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::marker::MARKER_ATTRIBUTE;
use hao_obf::pipeline::ProgressEvent;
use hao_obf::Obfuscator;

/// A minimal valid class library: one public class with a default constructor.
fn tiny_module() -> Module {
    let mut module = Module::new("Tiny", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let object_ctor = module
        .import_method_on(
            &object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();

    let thing = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::BeforeFieldInit,
        "Tiny",
        "Thing",
        Some(object),
    ));
    thing.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ldarg(0).emit(Instruction::call(object_ctor));
        e.ret();
    })));
    module
}

fn has_marker_attribute(module: &Module) -> bool {
    module
        .module
        .get()
        .custom_attributes
        .iter()
        .any(|ca| ca.type_name().ends_with(MARKER_ATTRIBUTE))
}

fn marker_type_count(module: &Module) -> usize {
    module
        .types
        .iter()
        .filter(|t| t.get().name == MARKER_ATTRIBUTE)
        .count()
}

#[test]
fn default_does_not_stamp() {
    // The marker is opt-in: a default obfuscation leaves no provenance stamp.
    let mut module = tiny_module();
    Obfuscator::new().obfuscate(&mut module).unwrap();
    assert!(
        !has_marker_attribute(&module),
        "no marker stamped by default"
    );
    assert_eq!(marker_type_count(&module), 0, "no marker type by default");
}

#[test]
fn stamps_and_round_trips() {
    let mut module = tiny_module();
    assert!(!has_marker_attribute(&module), "starts unmarked");

    Obfuscator::new()
        .with_marker(true)
        .obfuscate(&mut module)
        .unwrap();
    assert!(
        has_marker_attribute(&module),
        "stamped after obfuscate with the marker enabled"
    );
    assert_eq!(marker_type_count(&module), 1, "marker type defined");

    let bytes = module.write().expect("write");
    let reloaded = Module::from_bytes(&bytes).expect("reload");
    assert!(
        has_marker_attribute(&reloaded),
        "marker attribute survives write/reload"
    );
    assert_eq!(
        marker_type_count(&reloaded),
        1,
        "marker type survives write/reload"
    );
}

#[test]
fn mark_is_idempotent() {
    let mut module = tiny_module();
    let obf = Obfuscator::new().with_marker(true);
    obf.obfuscate(&mut module).unwrap();
    obf.obfuscate(&mut module).unwrap();
    assert_eq!(marker_type_count(&module), 1, "marker type defined once");
    let attrs = module
        .module
        .get()
        .custom_attributes
        .iter()
        .filter(|ca| ca.type_name().ends_with(MARKER_ATTRIBUTE))
        .count();
    assert_eq!(attrs, 1, "stamped once");
}

#[test]
fn progress_events_fire() {
    let mut module = tiny_module();
    let mut events: Vec<String> = Vec::new();
    {
        let mut sink = |e: &ProgressEvent| events.push(format!("{e:?}"));
        Obfuscator::new()
            .obfuscate_with(&mut module, &mut sink)
            .unwrap();
    }
    assert!(events.iter().any(|e| e.contains("Begin")), "{events:?}");
    assert!(events.iter().any(|e| e.contains("End")), "{events:?}");
}
