//! Anti-dump injects a Windows-guarded, in-memory PE-header scrub. Running the
//! scrub needs a live CLR (verified separately under Wine); this test checks the
//! emitted *structure* (no runtime needed), which also exercises the two macro
//! features the pass relies on: `dotnet_class!`'s `extern fn … = pinvoke(..)`
//! form and `managed_body!`'s `out` byref argument.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::protections::anti_dump::AntiDump;
use hao_obf::Obfuscator;

/// A trivial module with one empty static method.
fn tiny_module() -> Module {
    let mut m = Module::new("Tiny", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let program = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "App",
        "Program",
        Some(object),
    ));
    program.add_method(
        Method::public_static("Noop", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ret();
            }),
        ),
    );
    m
}

#[test]
fn anti_dump_injects_pinvokes_and_cctor_scrub() {
    let mut module = tiny_module();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(AntiDump::new())
        .obfuscate(&mut module)
        .unwrap();

    // The helper type carries the two kernel32 P/Invokes and the scrub method.
    let antidump = module
        .find_type_by_full_name("Hao.AntiDump")
        .expect("AntiDump helper type");
    let td = antidump.get();
    let find = |name: &str| td.methods.iter().find(|m| m.get().name == name).cloned();

    for entry in ["GetModuleHandleW", "VirtualProtect"] {
        let m = find(entry).unwrap_or_else(|| panic!("{entry} P/Invoke exists"));
        let md = m.get();
        let im = md
            .impl_map
            .as_ref()
            .unwrap_or_else(|| panic!("{entry} has an ImplMap"));
        assert_eq!(im.scope.get().name, "kernel32.dll");
        assert_eq!(im.import_name, entry);
        assert!(md.flags.contains(MethodFlags::PinvokeImpl));
        assert!(md.body.is_none(), "a P/Invoke method has no IL body");
    }

    // `VirtualProtect`'s 4th parameter is `out` → a byref (`uint&`) in the sig.
    let vp = find("VirtualProtect").unwrap();
    let last = vp.get().signature.params.last().cloned().unwrap();
    assert!(
        matches!(last, TypeSig::ByRef(_)),
        "VirtualProtect's out param is byref, got {last:?}"
    );

    // The scrub guards on IsOSPlatform and calls VirtualProtect.
    let scrub = find("Scrub").expect("Scrub method");
    let body = scrub.get().body.clone().expect("Scrub has a body");
    let calls: Vec<String> = body
        .instructions
        .iter()
        .filter_map(|i| i.callee().map(|t| t.name()))
        .collect();
    assert!(
        calls.iter().any(|n| n == "IsOSPlatform"),
        "scrub is guarded by an OS check: {calls:?}"
    );
    assert!(
        calls.iter().any(|n| n == "VirtualProtect"),
        "scrub calls VirtualProtect: {calls:?}"
    );

    // The module cctor calls `AntiDump.Scrub()` at load.
    let global = module.global_type().unwrap();
    let cctor = global
        .get()
        .methods
        .iter()
        .find(|m| m.get().is_cctor())
        .cloned()
        .expect("module cctor");
    let cctor_body = cctor.get().body.clone().unwrap();
    assert!(
        cctor_body
            .instructions
            .iter()
            .any(|i| i.callee().map(|t| t.name()).as_deref() == Some("Scrub")),
        "module cctor calls Scrub"
    );
}
