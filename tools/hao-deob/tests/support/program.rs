//! A console program built in code, and the checks that a transformation
//! left what it prints unchanged.

use hao::dotnet::il::{Emitter, MethodBody, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// A console module with `Console.WriteLine(int)` imported.
pub struct Program {
    pub module: Module,
    pub write_line: MemberToken,
    pub class: Entry<TypeDef>,
}

impl Program {
    pub fn new(name: &str) -> Self {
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

    pub fn add_static(&self, name: &str, sig: MethodSig, body: MethodBody) -> Entry<Method> {
        self.class
            .add_method(Method::public_static(name, sig).with_body(body))
    }

    pub fn finish(mut self, main: MethodBody) -> Module {
        let main = self.add_static("Main", MethodSig::new_static(TypeSig::VOID, vec![]), main);
        self.module.entry_point = Some(main);
        self.module
    }
}

/// Deobfuscates `build()`, asserts the output still behaves like the input
/// under `dotnet` (when installed), and returns the reloaded result for
/// structural checks.
pub fn deobfuscate_and_compare(name: &str, build: impl Fn() -> Module) -> Module {
    let before = build().write().unwrap();
    let after = hao_deob::deobfuscate(build()).unwrap().write().unwrap();
    match super::run_stdout(&before, name) {
        Some(expected) => {
            let actual = super::run_stdout(&after, name).unwrap();
            assert_eq!(expected, actual, "deobfuscation changed what {name} prints");
        }
        None => eprintln!("skipping run: dotnet not installed"),
    }
    Module::from_bytes(&after).unwrap()
}

/// Like [`deobfuscate_and_compare`], for one engine pass run on its own
/// (passes a module's detected protector would run, but the protector-agnostic
/// cleanup doesn't).
pub fn transform_and_compare(
    name: &str,
    build: impl Fn() -> Module,
    pass: impl Fn(&mut Module),
) -> Module {
    let before = build().write().unwrap();
    let mut module = build();
    pass(&mut module);
    let after = module.write().unwrap();
    match super::run_stdout(&before, name) {
        Some(expected) => {
            let actual = super::run_stdout(&after, name).unwrap();
            assert_eq!(expected, actual, "{name}: the pass changed what it prints");
        }
        None => eprintln!("skipping run: dotnet not installed"),
    }
    Module::from_bytes(&after).unwrap()
}

/// The names of the methods `method` calls, in order.
pub fn callees(module: &Module, class: &str, method: &str) -> Vec<String> {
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

/// Main prints each of `checks()` in turn.
pub fn print_each(program: Program, checks: &[Entry<Method>]) -> Module {
    let write_line = program.write_line.clone();
    let checks = checks.to_vec();
    program.finish(Emitter::build(move |e| {
        for check in &checks {
            e.call(check.clone());
            e.call(&write_line);
        }
        e.ret();
    }))
}

/// Loads of the static `field` left in `class::method`.
pub fn loads_of(module: &Module, class: &str, method: &str, field: &str) -> usize {
    let method = module.find_method(class, method).unwrap();
    let method = method.get();
    method
        .body
        .as_ref()
        .unwrap()
        .instructions
        .iter()
        .filter(|i| i.opcode == OpCode::Ldsfld)
        .filter(|i| matches!(&i.operand, Operand::Token(t) if t.name() == field))
        .count()
}
