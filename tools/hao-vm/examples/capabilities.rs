//! Shaping what a run can do with a [`Vm`]: sandbox by disabling opcodes, change
//! an opcode's behaviour by overriding or tracing it, and resolve native
//! (`[DllImport]`) calls through an [`ExternHandler`].
//!
//! With the `native` feature on, the last section also marshals an [`ExternCall`]
//! into the `native` crate (signature + arguments) — the step a handler takes
//! before calling the real library.
//!
//! Run with: `cargo run -p hao-vm --example capabilities`
//! (add `--features native` to see the marshalling section).

use std::cell::Cell;
use std::rc::Rc;

use hao::dotnet::il::{Emitter, OpCode};
use hao::dotnet::signature::{MethodSig, TypeSig};
use hao::prelude::*;
use hao_vm::{
    builtin_step, run_method, ExternCall, ExternHandler, ExternOutcome, Host, Run, StaticStore,
    Value, Vm, VmOptions,
};

fn main() {
    sandboxing();
    changing_opcode_behaviour();
    native_calls();
}

/// Disable the opcodes untrusted IL must not use — it then *cannot* reach them.
fn sandboxing() {
    println!("== sandboxing ==");
    // int Double(int x) => x * 2;
    let doubler = Emitter::build(|e| {
        e.ldarg(0);
        e.ldc_i4(2);
        e.op(OpCode::Mul);
        e.ret();
    });
    let run = |vm: &Vm| {
        let opts = VmOptions {
            vm: Some(vm),
            ..VmOptions::default()
        };
        Run::body(&doubler)
            .args(&[Value::I32(21)])
            .statics(&mut StaticStore::new())
            .options(opts)
            .value()
    };
    println!("  full():        Double(21) => {:?}", run(&Vm::full()));
    // Disabling `mul` means the run can't take it, so nothing folds.
    println!(
        "  disable(mul):  Double(21) => {:?}",
        run(&Vm::full().disable(OpCode::Mul))
    );
    // Vm::sandbox() is the ready-made allow-list: computation only.
    println!("  sandbox():     Double(21) => {:?}", run(&Vm::sandbox()));
    // Vm::empty() enables nothing: an allow-list names every opcode it permits.
    let allow_list = Vm::empty().enable_all([OpCode::Ldarg_0, OpCode::Ldc_I4_2, OpCode::Ret]);
    println!(
        "  empty() + 3:   can_run => {:?}",
        allow_list.can_run(&doubler)
    );
    println!(
        "  ... + mul:     Double(21) => {:?}",
        run(&allow_list.enable(OpCode::Mul))
    );
}

/// Override an opcode (delegating to the built-in semantics) or trace every one —
/// neither changes the result.
fn changing_opcode_behaviour() {
    println!("== changing opcode behaviour ==");
    // int Inc(int x) => x + 1;
    let incr = Emitter::build(|e| {
        e.ldarg(0);
        e.ldc_i4(1);
        e.op(OpCode::Add);
        e.ret();
    });

    // Decorator: count every `add`, then call the built-in handler so the result
    // is unchanged.
    let adds = Rc::new(Cell::new(0u32));
    let tally = adds.clone();
    let decorated = Vm::full().override_op(OpCode::Add, move |insn, emu, ctx| {
        tally.set(tally.get() + 1);
        builtin_step(insn, emu, ctx)
    });
    let opts = VmOptions {
        vm: Some(&decorated),
        ..VmOptions::default()
    };
    let out = Run::body(&incr)
        .args(&[Value::I32(41)])
        .statics(&mut StaticStore::new())
        .options(opts)
        .value();
    println!(
        "  override add:  Inc(41) => {:?} ({} add(s) seen)",
        out,
        adds.get()
    );

    // Tracer: observe every instruction before it runs.
    let traced = Vm::full().inspect(|insn| println!("    trace: {:?}", insn.opcode));
    let opts = VmOptions {
        vm: Some(&traced),
        ..VmOptions::default()
    };
    let _ = Run::body(&incr)
        .args(&[Value::I32(41)])
        .statics(&mut StaticStore::new())
        .options(opts)
        .value();
}

/// Resolve a native call through an [`ExternHandler`].
fn native_calls() {
    println!("== native (P/Invoke) calls ==");
    let (module, caller) = pinvoke_module();

    // With no handler, a native call can't be evaluated.
    println!(
        "  no handler:    Caller() => {:?}",
        run_method(&caller, &[])
    );

    // With a canned handler, GetTickCount folds to 42, so Caller folds to 43.
    let handler = Canned;
    let opts = VmOptions {
        host: Host {
            pinvoke: Some(&handler),
            ..Host::default()
        },
        ..VmOptions::default()
    };
    println!(
        "  canned 42:     Caller() => {:?}",
        Run::method(&caller)
            .statics(&mut StaticStore::new())
            .options(opts)
            .value()
    );
    let _ = module; // keep the module (and `caller`'s backing) alive

    marshalling();
}

#[cfg(feature = "native")]
fn marshalling() {
    use hao_vm::value::FloatWidth;
    println!("  -- native-crate marshalling (feature `native`) --");
    // long Scale(int a, double b)
    let sig = MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT32, TypeSig::FLOAT64]);
    let args = [Value::I32(7), Value::F64(1.5, FloatWidth::R8)];
    let call = ExternCall {
        library: "mathlib",
        entry_point: "Scale",
        signature: &sig,
        args: &args,
    };
    let nsig = call.native_signature().expect("marshal signature");
    let nargs = call.native_args().expect("marshal args");
    println!("     signature: {:?} -> {:?}", nsig.args(), nsig.ret());
    println!("     arguments: {:?}", nargs);
    // A handler that really runs the library is then a one-liner — no `native`
    // import needed, since `call_native` (and `hao_vm::native`) wrap it:
    //     match unsafe { call.call_native() } {
    //         Ok(v) => ExternOutcome::Value(v),
    //         Err(_) => ExternOutcome::Bail,
    //     }
    println!("     (a handler calls `unsafe {{ call.call_native() }}` to run it for real)");
}

#[cfg(not(feature = "native"))]
fn marshalling() {
    println!("  (build with --features native to see ExternCall marshalling)");
}

/// Answers `kernel32.dll!GetTickCount` with a constant; declines everything else.
struct Canned;
impl ExternHandler for Canned {
    fn call(&self, call: &ExternCall<'_>) -> ExternOutcome {
        if call.library == "kernel32.dll" && call.entry_point == "GetTickCount" {
            ExternOutcome::Value(Value::I32(42))
        } else {
            ExternOutcome::Unknown
        }
    }
}

/// `static int Caller() => GetTickCount() + 1;` where `GetTickCount` is a
/// P/Invoke import of kernel32.dll.
fn pinvoke_module() -> (
    Module,
    hao::dotnet::entries::Entry<hao::dotnet::entries::Method>,
) {
    let mut module = Module::new("Cap", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let kernel32 = module.add_module_ref("kernel32.dll");
    let holder = module.add_static_class("Cap", "H").unwrap();
    let tick = holder.add_method(Method::new_pinvoke(
        "GetTickCount",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        kernel32,
        "GetTickCount",
        PInvokeMapFlags::empty(),
    ));
    let caller = holder.add_method(
        Method::public_static("Caller", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.call(tick.clone());
                e.ldc_i4(1);
                e.op(OpCode::Add);
                e.ret();
            }),
        ),
    );
    (module, caller)
}
