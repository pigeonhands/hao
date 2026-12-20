//! Running the deobfuscation pipeline over hao-obf's *default-settings* output
//! must do real work and report it. Obfuscate a branchy, string-carrying module
//! with the default-on protection set, deobfuscate it, and assert the pipeline
//! detects hao-obf, emits progress events and reverses control-flow flattening.
//!
//! The encrypted string stays encrypted: the opaque-predicate guard hao-obf
//! prepends to every method, its decrypters included, branches on
//! `Environment.ProcessorCount`. Decryption replaces a call by the value one VM
//! run computed, so it runs strictly pure and refuses a run that reads the
//! environment — the machine running the deobfuscator says nothing about the
//! machine running the program. Proving the guard's outcome is the same for
//! every processor count is beyond the engine today.

use hao::dotnet::il::{OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_deob::{Pipeline, Progress, ProgressEvent};
use hao_obf::{BuiltinProtection, Obfuscator};

const SECRET: &str = "hello secret world";

/// `static string Pick(bool b) => b ? SECRET : "nope";` — branchy enough for
/// control-flow flattening, with a literal for the constants pass.
fn module_with_branchy_secret() -> Module {
    let mut m = Module::new("Secret", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = m.corlib_type(SystemType::Object).unwrap();
    let program = m.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Program",
        Some(object),
    ));
    program.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
            "Pick",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::BOOL]),
        )
        .with_body(Emitter::build(|e| {
            let els = e.label();
            e.ldarg(0);
            e.branch(OpCode::Brfalse, els);
            e.ldstr(SECRET);
            e.ret();
            e.mark(els);
            e.ldstr("nope");
            e.ret();
        })),
    );
    m
}

fn pick_body(module: &Module) -> hao::dotnet::il::MethodBody {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Pick")
        .expect("Pick exists")
        .get()
        .body
        .clone()
        .expect("Pick has a body")
}

fn has_switch(body: &hao::dotnet::il::MethodBody) -> bool {
    body.instructions.iter().any(|i| i.opcode == OpCode::Switch)
}

fn has_literal(body: &hao::dotnet::il::MethodBody, s: &str) -> bool {
    body.instructions
        .iter()
        .any(|i| matches!(&i.operand, Operand::String(lit) if lit == s))
}

/// Collects every emitted event for inspection.
#[derive(Default)]
struct Collector(Vec<ProgressEvent>);
impl Progress for Collector {
    fn event(&mut self, event: &ProgressEvent) {
        self.0.push(event.clone());
    }
}

/// The default-on set minus `Rename`, so the injected scaffolding keeps its
/// recognizable names and detection is deterministic for the assertion.
fn default_set_without_rename() -> Obfuscator {
    BuiltinProtection::default_set()
        .into_iter()
        .filter(|p| !matches!(p, BuiltinProtection::Rename(_)))
        .fold(Obfuscator::new(), |o, p| o.add_protection(p))
        .with_seed(1)
}

#[test]
fn deobfuscates_default_hao_obf_output_and_emits_progress() {
    let mut module = module_with_branchy_secret();
    default_set_without_rename().obfuscate(&mut module).unwrap();

    // The obfuscation really did something to reverse.
    let obf = pick_body(&module);
    assert!(
        !has_literal(&obf, SECRET),
        "the constants pass should have encrypted the literal"
    );

    let mut events = Collector::default();
    let module = Pipeline::with_builtins()
        .run_with(module, &mut events)
        .unwrap();
    let events = events.0;

    // The bracket events always fire.
    assert!(matches!(events.first(), Some(ProgressEvent::Begin { .. })));
    assert!(matches!(events.last(), Some(ProgressEvent::End)));

    // The pipeline recognizes hao-obf's own output and runs its deobfuscator (not
    // merely the protector-agnostic cleanup).
    let detected_hao_obf = events
        .iter()
        .any(|e| matches!(e, ProgressEvent::Detected { name, .. } if name == "hao-obf"));
    assert!(
        detected_hao_obf,
        "hao-obf must detect its own default output; events were: {events:#?}"
    );

    // And it actually undoes the protections, rather than leaving the module as-is.
    let deob = pick_body(&module);
    assert!(
        !has_switch(&deob),
        "control-flow flattening should be reversed"
    );
    // Not recovered (see the module docs), and not replaced by anything else:
    // the call that decrypts it at run time is still there.
    assert!(!has_literal(&deob, SECRET));
    assert!(
        deob.instructions
            .iter()
            .any(|i| matches!(i.opcode, OpCode::Call | OpCode::Callvirt)),
        "the decrypter call must stay when its result can't be proven"
    );
}
