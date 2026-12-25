//! hao-obf's output is recognized and cleaned whatever its injected types
//! and members are called. Each test protects a console program through
//! hao-obf's public API, gives everything the protection added a neutral
//! name, and checks that the module is still detected, that the helpers are
//! gone after deobfuscation, and that the program prints what it did before
//! it was protected.

mod support;

use std::collections::HashSet;

use hao::dotnet::il::{Emitter, OpCode, Operand};
use hao::prelude::*;
use hao_deob::prelude::*;
use hao_deob::HaoObf;
use hao_obf::pipeline::Protection;
use hao_obf::protections::anti_debug::AntiDebug;
use hao_obf::protections::anti_dump::AntiDump;
use hao_obf::protections::anti_tamper::AntiTamper;
use hao_obf::protections::constant_pool::ConstantPool;
use hao_obf::protections::constants::Constants;
use hao_obf::protections::opaque_field::OpaqueFieldPredicates;
use hao_obf::protections::reference_proxy::{ProxyMode, ReferenceProxy};
use hao_obf::protections::rename::Rename;
use hao_obf::protections::vm::Vm;
use hao_obf::{BuiltinProtection, Obfuscator};
use support::program::Program;

const NAME: &str = "Renamed";

/// ```text
/// static int Pick(int x) => x < 3 ? x * 77 : x + 1000;
/// static void Main() { print(Pick(5)); print(Pick(1)); print("secret".Length); }
/// ```
fn program() -> Module {
    let mut program = Program::new(NAME);
    let length = program
        .module
        .import_well_known_method(well_known::WellKnownMethod::String(
            well_known::StringMethod::GetLength,
        ))
        .unwrap();
    let pick = program.add_static(
        "Pick",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        Emitter::build(|e| {
            let small = e.label();
            e.ldarg(0).ldc_i4(3);
            e.branch(OpCode::Blt, small);
            e.ldarg(0).ldc_i4(1000).op(OpCode::Add).ret();
            e.mark(small);
            e.ldarg(0).ldc_i4(77).op(OpCode::Mul).ret();
        }),
    );
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.ldc_i4(5).call(pick.clone()).call(&write_line);
        e.ldc_i4(1).call(pick.clone()).call(&write_line);
        e.ldstr("secret").callvirt(length).call(&write_line);
        e.ret();
    }))
}

fn type_names(module: &Module) -> HashSet<String> {
    module
        .all_types()
        .iter()
        .map(|ty| ty.get().full_name())
        .collect()
}

/// Renames every type `module` has beyond `original`, with its fields and
/// methods, keeping only the names the runtime goes by (constructors, a
/// delegate's `Invoke`, a P/Invoke's import).
fn rename_added(module: &Module, original: &HashSet<String>) {
    let added: Vec<Entry<TypeDef>> = module
        .all_types()
        .into_iter()
        .filter(|ty| !original.contains(&ty.get().full_name()))
        .collect();
    for (number, ty) in added.iter().enumerate() {
        let is_delegate = ty.get().is_delegate();
        let (fields, methods) = {
            let ty = ty.get();
            (ty.fields.clone(), ty.methods.clone())
        };
        for (index, field) in fields.iter().enumerate() {
            field.get_mut().name = format!("f{index}");
        }
        for (index, method) in methods.iter().enumerate() {
            let keeps_name = {
                let method = method.get();
                is_delegate
                    || method.flags.contains(MethodFlags::SpecialName)
                    || method.flags.contains(MethodFlags::PinvokeImpl)
            };
            if !keeps_name {
                method.get_mut().name = format!("m{index}");
            }
        }
        let mut ty = ty.get_mut();
        ty.namespace = String::new();
        ty.name = format!("T{number}");
    }
}

/// The program under `protection`, with everything it added renamed.
fn protected_and_renamed(protection: impl Protection + 'static) -> Module {
    let mut module = program();
    let original = type_names(&module);
    Obfuscator::new()
        .with_seed(7)
        .add_protection(protection)
        .obfuscate(&mut module)
        .unwrap();
    rename_added(&module, &original);
    assert!(
        !type_names(&module).iter().any(|name| name.contains("Hao")),
        "the renaming left an original name"
    );
    module
}

/// Checks that `cleaned` prints what the unprotected program prints.
fn prints_the_same(cleaned: &Module) {
    let expected = support::run_stdout(&program().write().unwrap(), NAME);
    match expected {
        Some(expected) => {
            let actual = support::run_stdout(&cleaned.write().unwrap(), NAME).unwrap();
            assert_eq!(expected, actual);
        }
        None => eprintln!("skipping run: dotnet not installed"),
    }
}

/// Deobfuscates `module` and checks that only the program's own types are
/// left and that it prints what the unprotected program prints.
fn clean_and_check(module: Module) {
    let cleaned = Pipeline::with_builtins().run(module).unwrap();
    assert_eq!(type_names(&cleaned), type_names(&program()));
    prints_the_same(&cleaned);
}

fn recognized_and_cleaned(protection: impl Protection + 'static) {
    let module = protected_and_renamed(protection);
    assert_eq!(HaoObf.detect(&module), Detection::Heuristic);
    clean_and_check(module);
}

#[test]
fn renamed_string_decoders() {
    recognized_and_cleaned(Constants::new());
}

#[test]
fn a_renamed_constant_pool() {
    recognized_and_cleaned(ConstantPool::new());
}

#[test]
fn renamed_delegate_proxies() {
    recognized_and_cleaned(ReferenceProxy {
        mode: ProxyMode::Delegate,
    });
}

#[test]
fn renamed_forwarders() {
    recognized_and_cleaned(ReferenceProxy {
        mode: ProxyMode::Forwarder,
    });
}

#[test]
fn a_renamed_interpreter() {
    recognized_and_cleaned(Vm::new());
}

#[test]
fn a_renamed_dump_guard() {
    recognized_and_cleaned(AntiDump::new());
}

#[test]
fn a_renamed_tamper_guard() {
    recognized_and_cleaned(AntiTamper::new());
}

#[test]
fn a_debugger_exit() {
    recognized_and_cleaned(AntiDebug::new());
}

/// A key holder is, by shape, any static class with one integer field, so a
/// renamed one is not detected. Forced, the deobfuscator leaves the program
/// printing the same.
#[test]
fn a_renamed_key_holder_is_not_detected() {
    let module = protected_and_renamed(OpaqueFieldPredicates::new());
    assert_eq!(HaoObf.detect(&module), Detection::NotDetected);
    let cleaned = Pipeline::new().force(HaoObf).run(module).unwrap();
    prints_the_same(&cleaned);
}

/// Several protections at once, each one's helpers used through another's.
#[test]
fn renamed_helpers_used_through_each_other() {
    let mut module = program();
    let original = type_names(&module);
    Obfuscator::new()
        .with_seed(7)
        .add_protection(Constants::new())
        .add_protection(ConstantPool::new())
        .add_protection(ReferenceProxy::new())
        .add_protection(AntiDebug::new())
        .add_protection(AntiTamper::new())
        .obfuscate(&mut module)
        .unwrap();
    rename_added(&module, &original);
    assert_eq!(HaoObf.detect(&module), Detection::Heuristic);
    clean_and_check(module);
}

/// Every protection that is on by default, with direct-call proxies and every
/// name replaced: the proxies are generic methods, called through
/// instantiations, and each method starts with an opaque predicate, so the
/// helpers only show once a round of cleaning has run.
#[test]
fn the_default_protections_with_every_name_replaced() {
    let mut module = program();
    BuiltinProtection::default_set()
        .into_iter()
        .map(|protection| match protection {
            BuiltinProtection::Rename(_) => BuiltinProtection::Rename(Rename {
                rename_public: true,
                ..Rename::default()
            }),
            BuiltinProtection::ReferenceProxy(_) => {
                BuiltinProtection::ReferenceProxy(ReferenceProxy {
                    mode: ProxyMode::Forwarder,
                })
            }
            other => other,
        })
        .fold(Obfuscator::new().with_seed(7), |obfuscator, protection| {
            obfuscator.add_protection(protection)
        })
        .obfuscate(&mut module)
        .unwrap();

    let mut detected = false;
    let cleaned = Pipeline::with_builtins()
        .run_with(module, &mut |event: &ProgressEvent| {
            detected |= matches!(event, ProgressEvent::Detected { name, .. } if name == "hao-obf");
        })
        .unwrap();
    assert!(detected);
    let keeps_the_literal = cleaned.all_methods().iter().any(|method| {
        method.get().body.as_ref().is_some_and(|body| {
            body.instructions.iter().any(|instruction| {
                matches!(&instruction.operand, Operand::String(literal) if literal == "secret")
            })
        })
    });
    assert!(keeps_the_literal, "the string is recovered");
    prints_the_same(&cleaned);
}
