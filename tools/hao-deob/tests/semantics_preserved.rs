//! The generic cleanup runs on every module, protected or not, so it must never
//! change what a clean program does. Each test hand-builds a small console
//! program whose IL tempts one of the cleanup passes into an unsound rewrite,
//! deobfuscates it, and checks the rewrite did not happen — and, when `dotnet`
//! is installed, that the program prints the same before and after.

use std::process::Command;

use hao::dotnet::il::{Emitter, MethodBody, OpCode, Operand};
use hao::prelude::well_known::{EnvironmentMethod, SystemType, WellKnownMethod};
use hao::prelude::*;

/// A console module with `Console.WriteLine(int)` imported.
struct Program {
    module: Module,
    write_line: MemberToken,
    class: Entry<TypeDef>,
}

impl Program {
    fn new(name: &str) -> Self {
        let mut module = Module::new(name, ModuleKind::Console, TargetRuntime::NetCore(9));
        module.add_assembly_ref((
            WellKnownModule::SystemConsole,
            Version {
                major: 9,
                ..Default::default()
            },
        ));
        let console = module
            .import_type_from("System.Console", SystemType::Console)
            .unwrap();
        let write_line = module
            .import_method_on(
                &console,
                "WriteLine",
                MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
            )
            .unwrap();
        let class = module.add_static_class(name, "Program").unwrap();
        Self {
            module,
            write_line,
            class,
        }
    }

    fn add_static(&self, name: &str, sig: MethodSig, body: MethodBody) -> Entry<Method> {
        self.class
            .add_method(Method::public_static(name, sig).with_body(body))
    }

    fn finish(mut self, main: MethodBody) -> Module {
        let main = self.add_static("Main", MethodSig::new_static(TypeSig::VOID, vec![]), main);
        self.module.entry_point = Some(main);
        self.module
    }
}

/// Runs `bytes` under `dotnet` as `<name>.dll`; `None` when dotnet is missing.
fn run(name: &str, bytes: &[u8]) -> Option<String> {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("semantics")
        .join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{name}.runtimeconfig.json")),
        r#"{"runtimeOptions":{"tfm":"net9.0","framework":{"name":"Microsoft.NETCore.App","version":"9.0.0"}}}"#,
    )
    .unwrap();
    let dll = dir.join(format!("{name}.dll"));
    std::fs::write(&dll, bytes).unwrap();
    match Command::new("dotnet").arg(&dll).output() {
        Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => panic!("dotnet failed: {}", String::from_utf8_lossy(&o.stderr)),
        Err(_) => None,
    }
}

/// Deobfuscates `build()`, asserts the output still behaves like the input
/// under `dotnet` (when installed), and returns the reloaded result for
/// structural checks.
fn deobfuscate_and_compare(name: &str, build: impl Fn() -> Module) -> Module {
    let before = build().write().unwrap();
    let after = hao_deob::deobfuscate(build()).unwrap().write().unwrap();
    match run(name, &before) {
        Some(expected) => {
            let actual = run(name, &after).unwrap();
            assert_eq!(expected, actual, "deobfuscation changed what {name} prints");
        }
        None => eprintln!("skipping run: dotnet not installed"),
    }
    Module::from_bytes(&after).unwrap()
}

/// The names of the methods `method` calls, in order.
fn callees(module: &Module, class: &str, method: &str) -> Vec<String> {
    let method = module.find_method(class, method).unwrap();
    let method = method.get();
    method
        .body
        .as_ref()
        .unwrap()
        .instructions
        .iter()
        .filter(|i| matches!(i.opcode, OpCode::Call | OpCode::Callvirt))
        .filter_map(|i| match &i.operand {
            Operand::Token(t) => Some(t.name()),
            _ => None,
        })
        .collect()
}

/// `static int F() { Console.WriteLine(99); return 7; }` returns a constant,
/// but replacing `F()` with `7` would drop the line it prints.
fn effectful_call() -> Module {
    let program = Program::new("Effect");
    let write_line = program.write_line.clone();
    let f = program.add_static(
        "F",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            e.ldc_i4(99);
            e.call(&write_line);
            e.ldc_i4(7);
            e.ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(|e| {
        e.call(f.clone());
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn keeps_a_call_with_an_effect() {
    let clean = deobfuscate_and_compare("Effect", effectful_call);
    assert_eq!(
        callees(&clean, "Effect.Program", "Main"),
        ["F", "WriteLine"],
        "F() prints, so it must not be replaced by its result"
    );
}

/// `static int Cpus() => Environment.ProcessorCount;` depends on the machine
/// it runs on: folding it would freeze one machine's answer into the output.
fn environment_reader() -> Module {
    let mut program = Program::new("Env");
    let cpus = program
        .module
        .import_well_known_method(WellKnownMethod::Environment(
            EnvironmentMethod::GetProcessorCount,
        ))
        .unwrap();
    let reader = program.add_static(
        "Cpus",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            e.call(&cpus);
            e.ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(|e| {
        e.call(reader.clone());
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn keeps_an_environment_reader() {
    let clean = deobfuscate_and_compare("Env", environment_reader);
    assert_eq!(
        callees(&clean, "Env.Program", "Main"),
        ["Cpus", "WriteLine"],
        "Environment.ProcessorCount must not be folded to the host default"
    );
}

#[test]
fn string_decryption_keeps_effects_and_environment_readers() {
    // The decrypter resolver runs any static call with known arguments against
    // the initialized statics; it must refuse the same calls the inliner does.
    for (build, class) in [
        (effectful_call as fn() -> Module, "Effect.Program"),
        (environment_reader, "Env.Program"),
    ] {
        let module = build();
        assert_eq!(hao_deob::engine::constants::decrypt(&module), 0);
        assert_eq!(callees(&module, class, "Main").len(), 2, "{class}");
    }
}
