//! A user-defined protection can be added to the pipeline with
//! `Obfuscator::add_protection`, and `remove_protection::<T>`
//! controls which built-ins run.

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::pipeline::{Context, NoProgress, Protection};
use hao_obf::{Obfuscator, Result};

/// A trivial custom protection: prepend a `nop` to every non-empty method body.
#[derive(Debug)]
struct Nopper;

impl Protection for Nopper {
    fn name(&self) -> &str {
        "nopper"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut prepended = 0usize;
        for method in cx.module.all_methods() {
            let mut md = method.get_mut();
            if let Some(body) = md.body.as_mut() {
                if !body.instructions.is_empty() {
                    body.insert(0, [Instruction::simple(OpCode::Nop)]);
                    prepended += 1;
                }
            }
        }
        cx.report_count(prepended, "nops prepended");
        Ok(())
    }
}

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

#[test]
fn custom_protection_is_applied() {
    let mut module = tiny_module();
    // Only the custom pass (built-ins disabled).
    Obfuscator::new()
        .add_protection(Nopper)
        .obfuscate(&mut module)
        .unwrap();

    for method in module.all_methods() {
        let m = method.get();
        if let Some(body) = m.body.as_ref() {
            if !body.instructions.is_empty() {
                assert_eq!(
                    body.instructions[0].opcode,
                    OpCode::Nop,
                    "custom protection should have prepended a nop to {}",
                    m.name
                );
            }
        }
    }
}

#[test]
fn report_records_per_pass_stats() {
    let mut module = tiny_module();
    let report = Obfuscator::new()
        .add_protection(Nopper)
        .obfuscate_with(&mut module, &mut NoProgress)
        .unwrap();

    let stat = report
        .stats
        .iter()
        .find(|s| s.detail == "nops prepended")
        .expect("the custom pass's count is recorded");
    assert_eq!(stat.pass, "nopper", "the stat carries the pass name");
    assert_eq!(stat.count, 1, "one non-empty body got a nop");
}
