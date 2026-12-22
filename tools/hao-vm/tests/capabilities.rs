//! Per-opcode capability handles: the `Vm` table that drives a run.
//!
//! `Vm::full()` must reproduce the plain interpreter exactly (the
//! behaviour-preserving anchor for the capability refactor); `disable` makes an
//! opcode unavailable so a method that needs it bails; and an `override_op`
//! handler can decorate an opcode and delegate to the built-in semantics.

use std::cell::Cell;
use std::rc::Rc;

use hao::dotnet::il::{Emitter, Instruction, OpCode};
use hao::dotnet::signature::{MethodSig, TypeSig};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_vm::{
    builtin_step, run_method, ExternCall, ExternHandler, ExternOutcome, Host, OnMissing, Run,
    StaticStore, Value, Vm, VmError, VmOptions,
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
    let full = Run::method(&add)
        .args(&args)
        .statics(&mut StaticStore::new())
        .options(opts)
        .value();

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
    let got = Run::method(&add)
        .args(&[Value::I32(5), Value::I32(3)])
        .statics(&mut StaticStore::new())
        .options(opts)
        .value();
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
    let got = Run::method(&add)
        .args(&[Value::I32(5), Value::I32(3)])
        .statics(&mut StaticStore::new())
        .options(opts)
        .value();
    assert_eq!(
        got,
        Some(Value::I32(8)),
        "delegating to builtin_step preserves semantics"
    );
    assert_eq!(hits.get(), 1, "the override must see the one add executed");
}

/// A module with `static int Alloc() => new int[4].Length;`, returning its method.
fn alloc_module() -> (
    Module,
    hao::dotnet::entries::Entry<hao::dotnet::entries::Method>,
) {
    let mut module = Module::new("Cap", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let holder = module.add_static_class("Cap", "H").unwrap();
    let alloc = holder.add_method(
        Method::public_static("Alloc", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.ldc_i4(4);
                e.emit(Instruction::newarr(int32.clone()));
                e.op(OpCode::Ldlen);
                e.op(OpCode::Conv_I4);
                e.ret();
            }),
        ),
    );
    (module, alloc)
}

#[test]
fn sandbox_blocks_allocation_and_reports_it() {
    let (_module, alloc) = alloc_module();
    let vm = Vm::sandbox();

    // Pre-flight: the sandbox can't run a method that allocates.
    {
        let guard = alloc.get();
        let body = guard.body.as_ref().unwrap();
        assert_eq!(
            vm.can_run(body),
            Err(OpCode::Newarr),
            "can_run must refuse the allocating method up front"
        );
    }

    // Default policy (Error): the disabled opcode surfaces as MissingCapability.
    let opts = VmOptions {
        vm: Some(&vm),
        ..VmOptions::default()
    };
    let err = Run::method(&alloc)
        .statics(&mut StaticStore::new())
        .options(opts)
        .explained()
        .unwrap_err();
    assert!(
        matches!(err, VmError::MissingCapability(OpCode::Newarr)),
        "sandboxed newarr must surface as MissingCapability, got {err:?}"
    );
}

#[test]
fn on_missing_bail_is_quiet() {
    let (_module, alloc) = alloc_module();
    let vm = Vm::sandbox();
    // Bail policy: the same disabled opcode is an ordinary "couldn't fold", not a
    // loud MissingCapability.
    let opts = VmOptions {
        vm: Some(&vm),
        on_missing: OnMissing::Bail,
        ..VmOptions::default()
    };
    let err = Run::method(&alloc)
        .statics(&mut StaticStore::new())
        .options(opts)
        .explained()
        .unwrap_err();
    assert!(
        matches!(err, VmError::Unresolved(_)),
        "under Bail a disabled opcode is a quiet non-fold, got {err:?}"
    );
}

#[test]
fn inspect_observes_every_instruction() {
    let (_module, add) = add_module();
    let count = Rc::new(Cell::new(0u32));
    let seen = count.clone();
    let vm = Vm::full().inspect(move |_insn| seen.set(seen.get() + 1));
    let opts = VmOptions {
        vm: Some(&vm),
        ..VmOptions::default()
    };
    let got = Run::method(&add)
        .args(&[Value::I32(5), Value::I32(3)])
        .statics(&mut StaticStore::new())
        .options(opts)
        .value();
    assert_eq!(
        got,
        Some(Value::I32(8)),
        "inspect must not change semantics"
    );
    // ldarg.0, ldarg.1, add, ret.
    assert_eq!(
        count.get(),
        4,
        "the inspector must see every executed instruction"
    );
}

/// `static int Caller() => GetTickCount() + 1;` where `GetTickCount` is a
/// P/Invoke import of kernel32.dll, returning the caller.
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

#[test]
fn extern_handler_resolves_a_pinvoke() {
    let (_module, caller) = pinvoke_module();

    // With no extern handler, the native call can't be evaluated: Caller bails.
    assert_eq!(
        run_method(&caller, &[]),
        None,
        "without a handler a P/Invoke call is unevaluable"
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
    let got = Run::method(&caller)
        .statics(&mut StaticStore::new())
        .options(opts)
        .value();
    assert_eq!(
        got,
        Some(Value::I32(43)),
        "the extern handler's value must flow through the caller"
    );
}

fn missing(vm: &Vm, body: &hao::dotnet::il::MethodBody, args: &[Value]) -> Option<OpCode> {
    let options = VmOptions {
        vm: Some(vm),
        ..VmOptions::default()
    };
    let mut statics = StaticStore::new();
    let run = hao_vm::Run::body(body)
        .args(args)
        .statics(&mut statics)
        .options(options);
    match run.explained() {
        Err(VmError::MissingCapability(opcode)) => Some(opcode),
        Ok(_) => None,
        Err(other) => panic!("stopped for another reason: {other:?}"),
    }
}

#[test]
fn an_empty_vm_runs_only_what_is_enabled() {
    // int Add(int a, int b) => a + b;
    let body = Emitter::build(|e| {
        e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
    });
    let args = [Value::I32(2), Value::I32(3)];
    let empty = Vm::empty();
    assert_eq!(empty.can_run(&body), Err(OpCode::Ldarg_0));
    assert_eq!(missing(&empty, &body, &args), Some(OpCode::Ldarg_0));

    let loads = Vm::empty().enable_all([OpCode::Ldarg_0, OpCode::Ldarg_1, OpCode::Ret]);
    assert_eq!(missing(&loads, &body, &args), Some(OpCode::Add));
    assert!(loads.disabled().any(|opcode| opcode == OpCode::Add));
    assert!(!loads.disabled().any(|opcode| opcode == OpCode::Ret));

    let adds = loads.enable(OpCode::Add);
    assert_eq!(adds.can_run(&body), Ok(()));
    assert_eq!(missing(&adds, &body, &args), None);
    assert_eq!(Vm::full().disabled().count(), 0);
}

#[test]
fn the_sandbox_enables_computation_only() {
    let disabled: Vec<OpCode> = Vm::sandbox().disabled().collect();
    for opcode in [
        OpCode::Call,
        OpCode::Callvirt,
        OpCode::Calli,
        OpCode::Jmp,
        OpCode::Newobj,
        OpCode::Newarr,
        OpCode::Localloc,
        OpCode::Box,
        OpCode::Ldftn,
        OpCode::Ldvirtftn,
        OpCode::Constrained,
        OpCode::Ldsfld,
        OpCode::Stsfld,
        OpCode::Ldsflda,
        OpCode::Initobj,
    ] {
        assert!(disabled.contains(&opcode), "{opcode} is enabled");
    }
    for opcode in [
        OpCode::Add,
        OpCode::Ldarg_0,
        OpCode::Stloc_0,
        OpCode::Br,
        OpCode::Switch,
        OpCode::Conv_Ovf_I4,
        OpCode::Ldelem_I4,
        OpCode::Ret,
    ] {
        assert!(!disabled.contains(&opcode), "{opcode} is disabled");
    }
}

#[test]
fn the_sandbox_refuses_every_way_to_call_or_allocate() {
    let (_module, add) = add_module();
    let mut module = Module::new("Cap", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let sandbox = Vm::sandbox();
    let args = [Value::I32(1), Value::I32(2)];

    // return Add(a, b);  through a function pointer
    let target = add.clone();
    let through_pointer = Emitter::build(|e| {
        e.ldarg(0).ldarg(1);
        e.emit(Instruction::ldftn(target));
        e.calli(MethodSig::new_static(
            TypeSig::INT32,
            vec![TypeSig::INT32, TypeSig::INT32],
        ));
        e.ret();
    });
    assert_eq!(
        missing(&sandbox, &through_pointer, &args),
        Some(OpCode::Ldftn)
    );
    // With `ldftn` allowed, the `calli` is still refused.
    let pointers = Vm::sandbox().enable(OpCode::Ldftn);
    assert_eq!(
        missing(&pointers, &through_pointer, &args),
        Some(OpCode::Calli)
    );

    // jmp Add
    let target = add.clone();
    let jump = Emitter::build(|e| {
        e.emit(Instruction::new(
            OpCode::Jmp,
            hao::dotnet::il::Operand::Token(target.into()),
        ));
    });
    assert_eq!(missing(&sandbox, &jump, &args), Some(OpCode::Jmp));

    // stackalloc byte[16]
    let stack_block = Emitter::build(|e| {
        e.ldc_i4(16).op(OpCode::Conv_U).op(OpCode::Localloc);
        e.op(OpCode::Pop).ldc_i4(0).ret();
    });
    assert_eq!(missing(&sandbox, &stack_block, &[]), Some(OpCode::Localloc));

    // (object)a
    let boxing = Emitter::build(|e| {
        e.ldarg(0);
        e.emit(Instruction::new(
            OpCode::Box,
            hao::dotnet::il::Operand::Token(int32.into()),
        ));
        e.op(OpCode::Pop).ldc_i4(0).ret();
    });
    assert_eq!(missing(&sandbox, &boxing, &args), Some(OpCode::Box));
}

#[test]
fn a_constrained_call_goes_through_the_calls_handle() {
    use hao::prelude::well_known::ObjectMethod;
    let mut module = Module::new("Cap", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let to_string = module
        .import_well_known_method(ObjectMethod::ToString)
        .unwrap();
    // return a.ToString();   as `constrained. int32 callvirt Object::ToString`
    let body = Emitter::build(|e| {
        e.emit(Instruction::ldarga(0));
        e.emit(Instruction::new(
            OpCode::Constrained,
            hao::dotnet::il::Operand::Token(int32.into()),
        ));
        e.emit(Instruction::callvirt(to_string));
        e.ret();
    });
    let args = [Value::I32(42)];
    assert_eq!(missing(&Vm::full(), &body, &args), None);

    let no_virtual_calls = Vm::full().disable(OpCode::Callvirt);
    assert_eq!(
        missing(&no_virtual_calls, &body, &args),
        Some(OpCode::Callvirt)
    );

    // An override of `callvirt` sees the call the prefix makes.
    let seen = Rc::new(Cell::new(0u32));
    let tally = seen.clone();
    let counting = Vm::full().override_op(OpCode::Callvirt, move |insn, emu, ctx| {
        tally.set(tally.get() + 1);
        builtin_step(insn, emu, ctx)
    });
    assert_eq!(missing(&counting, &body, &args), None);
    assert_eq!(seen.get(), 1);
}

#[test]
fn a_handler_reaches_the_run_through_its_context() {
    use hao::dotnet::il::Emitter;
    // nop; nop; return 7;
    let body = Emitter::build(|e| {
        e.op(OpCode::Nop).op(OpCode::Nop).ldc_i4(7).ret();
    });
    // Each `nop` records where it is and how far the run has come.
    let seen = Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = seen.clone();
    let vm = Vm::full().override_op(OpCode::Nop, move |insn, emu, ctx| {
        record
            .borrow_mut()
            .push((ctx.pc, ctx.depth, ctx.run.report.steps));
        builtin_step(insn, emu, ctx)
    });
    let options = VmOptions {
        vm: Some(&vm),
        ..VmOptions::default()
    };
    let run = hao_vm::Run::body(&body).options(options);
    assert_eq!(run.value(), Some(Value::I32(7)));
    assert_eq!(*seen.borrow(), [(0, 0, 1), (1, 0, 2)]);
}
