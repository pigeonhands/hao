//! Round-trips hao-obf's anti-dump protection -> hao-deob: the obfuscator injects
//! a `Hao.AntiDump` helper and guards `<Module>::.cctor` with a call to
//! `AntiDump.Scrub`. The deobfuscator must strip that guard call and remove the
//! now-dead helper type, leaving a writable image.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::anti_dump::AntiDump;
use hao_obf::Obfuscator;

fn has_type_named(module: &Module, namespace: &str, name: &str) -> bool {
    module.all_types().iter().any(|t| {
        let td = t.get();
        td.namespace == namespace && td.name == name
    })
}

/// Whether `<Module>::.cctor` still calls `Hao.AntiDump::Scrub`.
fn module_cctor_calls_scrub(module: &Module) -> bool {
    let Some(global) = module.global_type() else {
        return false;
    };
    let global = global.get();
    global.methods.iter().any(|m| {
        let md = m.get();
        md.is_cctor()
            && md.body.as_ref().is_some_and(|b| {
                b.instructions.iter().any(|i| {
                    i.callee().is_some_and(|t| {
                        t.name() == "Scrub"
                            && t.declaring_type()
                                .is_some_and(|d| d.full_name() == "Hao.AntiDump")
                    })
                })
            })
    })
}

fn tiny_module() -> Module {
    let mut m = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let program = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    program.add_method(
        Method::public_static("Run", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ret();
            }),
        ),
    );
    m
}

#[test]
fn deobfuscates_anti_dump_guard() {
    let mut module = tiny_module();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(AntiDump::new())
        .obfuscate(&mut module)
        .unwrap();

    // Obfuscated: the helper and the cctor guard are present.
    assert!(
        has_type_named(&module, "Hao", "AntiDump"),
        "hao-obf should inject the AntiDump helper"
    );
    assert!(
        module_cctor_calls_scrub(&module),
        "hao-obf should guard <Module>::.cctor with AntiDump.Scrub"
    );

    // Deobfuscate: HaoObf auto-detects via the marker.
    let module = hao_deob::deobfuscate(module).unwrap();

    assert!(
        !module_cctor_calls_scrub(&module),
        "the AntiDump.Scrub guard should be stripped"
    );
    assert!(
        !has_type_named(&module, "Hao", "AntiDump"),
        "the dead AntiDump helper should be removed"
    );
    module.write().expect("deobfuscated image stays writable");
}
