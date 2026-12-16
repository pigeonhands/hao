//! Per-opcode capability handles: the `Vm` table that drives a run.
//!
//! `Vm::full()` must reproduce the plain interpreter exactly (the
//! behaviour-preserving anchor for the capability refactor); `disable` makes an
//! opcode unavailable so a method that needs it bails; and an `override_op`
//! handler can decorate an opcode and delegate to the built-in semantics.

use std::cell::Cell;
use std::rc::Rc;

use hao::dotnet::il::{Emitter, OpCode};
use hao::dotnet::signature::{MethodSig, TypeSig};
use hao::prelude::*;
use hao_vm::{
    builtin_step, run_method, run_method_with_options, StaticStore, Value, Vm, VmOptions,
};

/// A module with `static int Add(int a, int b) => a + b;`, returning its method.
fn add_module() -> (
    Module,
    hao::dotnet::entries::Entry<hao::dotnet::entries::Method>,
) {
    let mut module = Module::new("Cap", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Cap", "H").unwrap();
    let add = holder.add_method(
        Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Add);
            e.ret();
        })),
    );
    (module, add)
}

#[test]
fn full_reproduces_the_plain_interpreter() {
    let (_module, add) = add_module();
    let args = [Value::I32(5), Value::I32(3)];

    // No VM installed: the plain interpreter.
    let plain = run_method(&add, &args);
    // Vm::full(): every opcode Default -> builtin_step. Must match exactly.
    let vm = Vm::full();
    let opts = VmOptions {
        vm: Some(&vm),
        ..VmOptions::default()
    };
    let full = run_method_with_options(&add, &args, &mut StaticStore::new(), opts);

    assert_eq!(plain, Some(Value::I32(8)));
    assert_eq!(
        full, plain,
        "Vm::full() must reproduce the plain interpreter"
    );
}

#[test]
fn disabling_an_opcode_bails() {
    let (_module, add) = add_module();
    // A VM without `add`: the method needs it, so the run bails (no value).
    let vm = Vm::full().disable(OpCode::Add);
    let opts = VmOptions {
        vm: Some(&vm),
        ..VmOptions::default()
    };
    let got = run_method_with_options(
        &add,
        &[Value::I32(5), Value::I32(3)],
        &mut StaticStore::new(),
        opts,
    );
    assert_eq!(got, None, "a disabled opcode must make the run bail");
}

#[test]
fn an_override_can_decorate_and_delegate() {
    let (_module, add) = add_module();
    // Count every `add` and then delegate to the built-in semantics: the result
    // is unchanged and the interceptor observed the opcode.
    let hits = Rc::new(Cell::new(0u32));
    let seen = hits.clone();
    let vm = Vm::full().override_op(OpCode::Add, move |insn, emu, ctx| {
        seen.set(seen.get() + 1);
        builtin_step(insn, emu, ctx)
    });
    let opts = VmOptions {
        vm: Some(&vm),
        ..VmOptions::default()
    };
    let got = run_method_with_options(
        &add,
        &[Value::I32(5), Value::I32(3)],
        &mut StaticStore::new(),
        opts,
    );
    assert_eq!(
        got,
        Some(Value::I32(8)),
        "delegating to builtin_step preserves semantics"
    );
    assert_eq!(hits.get(), 1, "the override must see the one add executed");
}
