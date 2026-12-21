//! Obfuscating an already-obfuscated module must produce a valid module.
//!
//! Each protection injects runtime types with fixed names (`HaoStrings`,
//! `HaoPool`, …). A second run injects the same names again, so the output
//! would carry two top-level types of one `(namespace, name)` — invalid
//! metadata that the runtime rejects at load. The obfuscator renames the
//! collisions, so a second run still loads and runs.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::Obfuscator;

/// A console app: `Sum(int n)` returns `1 + … + n` through a loop, and `Main`
/// prints `Sum(5)` (15) and the literal string `"ok"`, enough to draw in the
/// constant, string and control-flow passes.
fn sum_module() -> Module {
    let mut module = Module::new("Reobf", ModuleKind::Console, TargetRuntime::NetCore(9));
    module.add_assembly_ref((
        WellKnownModule::SystemConsole,
        Version {
            major: 9,
            ..Default::default()
        },
    ));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let console = module
        .import_type_from("System.Console", SystemType::Console)
        .unwrap();
    let write_line_int = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();
    let write_line_str = module
        .import_method_on(
            &console,
            "WriteLine",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();

    let program = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    let sum = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Sum",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let s = e.declare_local(TypeSig::INT32);
            let i = e.declare_local(TypeSig::INT32);
            let (body, cond) = (e.label(), e.label());
            e.ldc_i4(0).stloc(s);
            e.ldc_i4(1).stloc(i);
            e.branch(OpCode::Br, cond);
            e.mark(body);
            e.ldloc(s).ldloc(i).op(OpCode::Add).stloc(s);
            e.ldloc(i).ldc_i4(1).op(OpCode::Add).stloc(i);
            e.mark(cond);
            e.ldloc(i).ldarg(0);
            e.branch(OpCode::Ble, body);
            e.ldloc(s).ret();
        })),
    );
    let main = program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Main",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(5)
                .emit(Instruction::call(sum.clone()))
                .emit(Instruction::call(write_line_int.clone()));
            e.ldstr("ok")
                .emit(Instruction::call(write_line_str.clone()));
            e.ret();
        })),
    );
    module.entry_point = Some(main);
    module
}

/// Top-level types sharing a `(namespace, name)` — the metadata the runtime
/// refuses to load.
fn duplicate_top_level_names(module: &Module) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut duplicates = Vec::new();
    for ty in module.types.iter() {
        let ty = ty.get();
        let key = format!("{}.{}", ty.namespace, ty.name);
        if !seen.insert(key.clone()) {
            duplicates.push(key);
        }
    }
    duplicates.sort();
    duplicates.dedup();
    duplicates
}

/// Obfuscate `module`, write it, and load the result back.
fn obfuscate_once(mut module: Module) -> Module {
    let obfuscator = Obfuscator::all();
    obfuscator.obfuscate(&mut module).expect("obfuscate");
    let bytes = obfuscator.write(&module).expect("write");
    Module::from_vec(bytes).expect("reload obfuscated module")
}

#[test]
fn re_obfuscating_keeps_type_names_unique() {
    let once = obfuscate_once(sum_module());
    assert_eq!(
        duplicate_top_level_names(&once),
        Vec::<String>::new(),
        "a single pass already collides"
    );

    let twice = obfuscate_once(once);
    assert_eq!(
        duplicate_top_level_names(&twice),
        Vec::<String>::new(),
        "a second pass injected the same fixed names again"
    );
}

#[test]
fn a_re_obfuscated_module_still_runs() {
    if !hao::testing::dotnet_available() {
        eprintln!("skipping: .NET host not available");
        return;
    }
    let mut module = sum_module();
    let obfuscator = Obfuscator::all();
    obfuscator.obfuscate(&mut module).expect("obfuscate 1");
    let once = obfuscator.write(&module).expect("write 1");

    let mut module = Module::from_vec(once).expect("reload 1");
    let obfuscator = Obfuscator::all();
    obfuscator.obfuscate(&mut module).expect("obfuscate 2");
    let twice = obfuscator.write(&module).expect("write 2");

    let out = hao::testing::run_under_dotnet(&twice, "Reobf").expect("run");
    assert!(
        out.status.success(),
        "re-obfuscated exe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("15") && stdout.contains("ok"), "{stdout}");
}
