//! Anti-ILDasm stamps SuppressIldasmAttribute on the assembly, is idempotent,
//! and survives a write/reload.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::anti_ildasm::AntiIlDasm;
use hao_obf::Obfuscator;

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
    thing.add_method(
        Method::new(
            MethodFlags::Public
                | MethodFlags::HideBySig
                | MethodFlags::SpecialName
                | MethodFlags::RTSpecialName,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).emit(Instruction::call(object_ctor));
            e.ret();
        })),
    );
    module
}

fn suppress_count(module: &Module) -> usize {
    module
        .assembly
        .as_ref()
        .map(|a| {
            a.get()
                .custom_attributes
                .iter()
                .filter(|c| c.type_name().ends_with("SuppressIldasmAttribute"))
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn stamps_suppress_attribute_and_round_trips() {
    let mut module = tiny_module();
    assert_eq!(suppress_count(&module), 0);

    Obfuscator::new()
        .add_protection(AntiIlDasm::new())
        .obfuscate(&mut module)
        .unwrap();
    assert_eq!(suppress_count(&module), 1, "attribute stamped");

    let bytes = module.write().expect("write");
    let reloaded = Module::from_bytes(&bytes).expect("reload");
    assert_eq!(suppress_count(&reloaded), 1, "survives round-trip");
}

#[test]
fn is_idempotent() {
    let mut module = tiny_module();
    let obf = Obfuscator::new().add_protection(AntiIlDasm::new());
    obf.obfuscate(&mut module).unwrap();
    obf.obfuscate(&mut module).unwrap();
    assert_eq!(suppress_count(&module), 1, "stamped once");
}
