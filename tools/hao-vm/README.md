# hao-vm

[![crates.io](https://img.shields.io/crates/v/hao-vm.svg)](https://crates.io/crates/hao-vm) [![docs.rs](https://img.shields.io/docsrs/hao-vm)](https://docs.rs/hao-vm) [![license](https://img.shields.io/crates/l/hao-vm.svg)](https://github.com/pigeonhands/hao)

Runs .NET method bodies without a runtime, built on [`hao`](../../core/hao). A `Run` interprets a
method's IL on values you give it and hands back the value it returns, or says why it has
none. Nothing of the target executes: there is no CLR, no JIT, no real heap and no thread, and
by default no file, clock or native library is touched either. It exists to fold constants,
resolve branch conditions, and run the self-contained decoders that obfuscators emit — so a
`ldc.i4 id; call Decrypt` collapses to the string it returns, statically.

```rust
use hao::dotnet::il::{Emitter, OpCode};
use hao_vm::{Run, Value, VmError};

// int Triple(int x) => x * 6 / 2;
let body = Emitter::build(|e| {
    e.ldarg(0).ldc_i4(6).op(OpCode::Mul).ldc_i4(2).op(OpCode::Div).ret();
});

let args = [Value::I32(7)];
assert_eq!(Run::body(&body).args(&args).value(), Some(Value::I32(21)));

// A value the run needs but doesn't know is never guessed.
let unknown = [Value::Unknown];
assert!(matches!(
    Run::body(&body).args(&unknown).explained(),
    Err(VmError::Unresolved(_))
));
```

The interpreter (`interp`) follows branches, loops and calls into the module's own methods,
including virtual, interface, generic and delegate calls. It models objects, structs, arrays,
pointers, static fields, boxing and exception handling, and answers for the BCL through
replaceable intrinsics: strings, numbers, collections, LINQ, streams, `Type` objects, tasks
and more. The sections below go through each. Under it sits the emulator (`emul`): the machine
state of one frame, usable on its own to fold a straight-line run of instructions. Both share
one [`Value`] model.

It is not a conformant CLR. There is no garbage collector, finalizer or second thread,
reflection goes as far as `Type` objects and their members' names, and the BCL is modeled
member by member: a call nothing models yields `Value::Unknown` and is listed in the run's
report.

Beyond `hao` it depends on `rust_decimal` (for `System.Decimal`), and on `flate2`, the
RustCrypto hashes, `native` and `facet` only under their [features](#features). Every default
dependency is pure Rust, so it builds for `wasm32` (without `std-fs`).

Because the input IL is untrusted, resource use is bounded by `VmLimits` on `VmOptions`
(`VmOptions::limits`): a **cumulative** step budget across nested calls (so a non-terminating
loop or deep chain can't run away; a BCL call that scans, copies or builds a large collection or
string is charged in proportion to it, one step per 64 elements), a nested-call-depth cap (runaway recursion), and a `newarr`
length cap (a hostile `ldc.i4 0x7FFFFFFF; newarr` can't OOM the host), and a cumulative heap
budget (`heap_bytes`, 256 MiB by default) charged by every array, `localloc` block, string,
builder and collection the run makes (so a string doubled in a loop, `PadLeft(int.MaxValue)` or
an array allocated per iteration stops the run instead of exhausting memory; the total is in
`VmReport::heap_bytes`). When a run stops on a
limit, `Run::explained` returns `VmError::LimitExceeded(Limit)` naming which one —
so hostile input is reported, not silently mis-folded. Defaults are generous; a deobfuscator
pointing the VM at untrusted input tightens them.

Every ECMA-335 opcode is modeled; an opcode the VM doesn't know stops the run, and
`Run::explained` returns `VmError::NotModeled` naming it. `jmp` runs its target with the
frame's arguments, `ckfinite` throws on NaN and infinity, and `break` and `no.` change nothing
(a debugger hook sees a `break` as it sees every instruction).
A TypedReference (`__makeref`) holds a pointer and its type: `refanyval` gives the pointer
back for the same type and throws `InvalidCastException` for another; `refanytype`'s handle is
not modeled (`Unknown`, as `ldtoken`'s).
A vararg call (`__arglist`) passes its extra arguments to the callee, whose `arglist` hands them
to an `ArgIterator`: `GetNextArg` gives each as a TypedReference typed as the call site passed
it. A vararg P/Invoke isn't made.

BCL methods have no IL to run, so the run's intrinsics handler answers for them (see
[Intrinsics](#intrinsics--change-how-bcl-members-behave)); by default the environment is fixed
(`Environment.ProcessorCount` is 1, `Environment.NewLine` is `"\n"`, the clock reads
2000-01-01T00:00:00Z on a machine set to UTC, `Guid.NewGuid()` counts up from
`00000000-0000-4000-8000-000000000001`) and nothing reads files.

## Concrete interpretation — run a whole method

[`eval`] runs a method body with concrete arguments and returns the value it produces,
following branches and loops. It returns `None` if the body reads or writes a static field
(it has no store; see [`Run`] below), needs a value that isn't known, or exceeds a limit.

```rust
use hao::dotnet::il::{Emitter, OpCode};
use hao_vm::{eval, Value};

// return 6 * 7;
let body = Emitter::build(|e| {
    e.ldc_i4(6);
    e.ldc_i4(7);
    e.op(OpCode::Mul);
    e.ret();
});
assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
```

Loops are followed, not unrolled by hand — this sums `0..n` with a real `for` loop in IL and
returns the result for a concrete `n`:

```rust
use hao::dotnet::il::{Emitter, OpCode};
use hao::dotnet::signature::TypeSig;
use hao_vm::{eval, Value};

// int sum = 0; for (int i = 0; i < n; i++) sum += i; return sum;   (n = arg0)
let body = Emitter::build(|e| {
    let sum = e.declare_local(TypeSig::INT32);
    let i = e.declare_local(TypeSig::INT32);
    let head = e.label();
    let loop_body = e.label();
    e.ldc_i4(0);
    e.stloc(sum);
    e.ldc_i4(0);
    e.stloc(i);
    e.branch(OpCode::Br, head);
    e.mark(loop_body);
    e.ldloc(sum);
    e.ldloc(i);
    e.op(OpCode::Add);
    e.stloc(sum);
    e.ldloc(i);
    e.ldc_i4(1);
    e.op(OpCode::Add);
    e.stloc(i);
    e.mark(head);
    e.ldloc(i);
    e.ldarg(0);
    e.branch(OpCode::Blt, loop_body);
    e.ldloc(sum);
    e.ret();
});
assert_eq!(eval(&body, &[Value::I32(5)]), Some(Value::I32(10))); // 0+1+2+3+4
```

[`Run`] is the configurable form: a target (`Run::method`, `Run::body`, or `Run::body_of` for a
body run as a given method's, whose declaring type it then uses and initializes), then any of `args`,
`instantiation`, `statics` and `options`, then how to end. `value()` gives the value or `None`,
`explained()` the value or a `VmError` saying why there is none, `reported()` the value with
the full `VmReport`, and `explained_with_report()` both the value or its `VmError` and the
report. `eval` and `run_method` are shorthands for a run with only arguments.

A run that stops says where. `VmReport::stop` is the first instruction that couldn't be
interpreted, in the innermost frame: a branch on a value that isn't known, or a call the model
can't answer, with the member it names.

```rust
use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::*;
use hao_vm::{Run, Value};

// static int Branch(bool flag) => flag ? 2 : 1;
let mut module = Module::new("Stops", ModuleKind::Dll, TargetRuntime::NetCore(9));
let holder = module.add_static_class("Stops", "Holder").unwrap();
let body = Emitter::build(|e| {
    let taken = e.label();
    e.ldarg(0).branch(OpCode::Brtrue, taken);
    e.ldc_i4(1).ret();
    e.mark(taken);
    e.ldc_i4(2).ret();
});
let method = holder.add_method(
    Method::public_static("Branch", MethodSig::new_static(TypeSig::INT32, vec![TypeSig::BOOL]))
        .with_body(body),
);
let (_, report) = Run::method(&method).args(&[Value::Unknown]).reported().unwrap();
let stop = report.stop.unwrap();
assert_eq!(stop.to_string(), "Stops.Holder::Branch [1] Brtrue");
```

A value that isn't known doesn't stop a run by itself. An unmodeled call's result, or an
in-module method's result that isn't known, is pushed as `Unknown`, and the run goes on until
something depends on it: a branch on it, an index from it, a call it is the receiver of.

## Abstract emulation — fold a straight-line run

Seed the known arguments, emulate each instruction, and read the top of the model stack.
Anything that isn't fully known stays `Unknown` and poisons whatever consumes it.

```rust
use hao::dotnet::il::{Emitter, OpCode};
use hao_vm::{Emulator, Value};

// arg0 * 10 + 5, with arg0 known to be 4
let body = Emitter::build(|e| {
    e.ldarg(0);
    e.ldc_i4(10);
    e.op(OpCode::Mul);
    e.ldc_i4(5);
    e.op(OpCode::Add);
    e.ret();
});

let mut emu = Emulator::new(1, 0); // 1 argument, 0 locals
emu.set_arg(0, Value::I32(4));
for insn in &body.instructions {
    if insn.opcode == OpCode::Ret {
        break;
    }
    emu.emulate(insn);
}
assert_eq!(emu.peek(), Value::I32(45));
```

An operation that faults on its known operands (an integer division by zero, a checked overflow
or out-of-range `conv.ovf`, an unchecked float conversion whose result ECMA-335 leaves
unspecified) is declined: `emulate` pushes `Unknown`. `try_emulate` returns the `Fault` instead,
which is how the interpreter throws `DivideByZeroException` or `OverflowException`. Native
integers are 64-bit (`conv.i` gives an `I64`), and an `int32` combined with one is widened first,
as the JIT does. `float32` results are rounded to `float32`.

## Strict pure evaluation

That permissiveness suits folding, but not a caller that *replaces* a call with the value a run
computed, such as an inliner or a string decrypter: a skipped `Console.WriteLine` would be
dropped from the output, and `Environment.ProcessorCount` or `DateTime.Now` would be frozen to
the host's default answer. Set `VmOptions::purity` to `Purity::Strict` (or call `eval_pure`)
and the run stops on the first unmodeled call, call with an effect outside the run or that reads
the environment (`has_effect_or_reads_environment` lists them: console and file IO, the
environment, the clock, new GUIDs, sleeping, `AppendLine`'s platform newline, …), or P/Invoke
call. `VmReport::impurity` and `VmError::Impure` say which:

```rust
use hao::dotnet::il::{Emitter, Instruction};
use hao::prelude::well_known::ConsoleMethod;
use hao::prelude::*;
use hao_vm::{eval, eval_pure, Value};

let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
let write = module.import_well_known_method(ConsoleMethod::WriteLineStr).unwrap();
// Console.WriteLine("hi"); return 5;
let body = Emitter::build(|e| {
    e.ldstr("hi").emit(Instruction::call(write));
    e.ldc_i4(5).ret();
});
assert_eq!(eval(&body, &[]), Some(Value::I32(5))); // the output is dropped
assert_eq!(eval_pure(&body, &[]), None);           // so it can't replace the call
```

Modeled value computations (strings, math, collections, streams of the run's own, the
module's manifest resources) still run.

A strict run may still read and write state that outlives it: static fields, and arrays or
objects it was handed. `Purity::ArgumentsOnly` refuses those too, so the value is a function of
the arguments alone and the run leaves nothing behind. On top of what `Strict` refuses, the run
gives no value once the entry method or anything it reaches (a callee, a constructor, an
override) does one of these:

| The run | `VmReport::impurity` |
|---|---|
| writes a static field | `Impurity::StaticWrite("Ns.Type::Field")` |
| writes an array, object or modeled BCL object it didn't allocate (an argument, or something reached through a static) | `Impurity::HeapWrite` |
| reads a static field whose value isn't known to be the same at every call, by name or through an address of it the run was handed | `Impurity::StaticRead("Ns.Type::Field")` |

Which statics read the same at every call is the caller's to say. Set
`VmOptions::invariant_statics` and the run reads the statics the function answers `true` for,
and no other: it is asked about every static, `initonly` ones included, so it can turn down one
whose type initializer hasn't completed where the call stands. With none set, the run reads
only what it can tell for itself: an `initonly` field of a type that is immutable data (a
number, `bool`, `char`, string, enum, or a struct made of those) whose type's initializer wasn't
abandoned part-way. `initonly` fixes the slot, not what an array or object in it holds, so an
`initonly` array is not read on the run's own word. A `const` field is always read, and so are
the statics of a type the run is itself initializing.

A type initializer the run triggers (`VmOptions::init_types`) may set up the statics of the
types being initialized and write what it allocates; once it has finished, what it left in
those statics is no longer the run's to write.

```rust
use hao::dotnet::il::{Emitter, OpCode};
use hao_vm::{Impurity, Purity, Run, Value, VmError, VmOptions};

// static int Poke(int[] a) { a[0] = 9; return 1; }
let body = Emitter::build(|e| {
    e.ldarg(0).ldc_i4(0).ldc_i4(9).op(OpCode::Stelem_I4);
    e.ldc_i4(1).ret();
});
let args = [Value::array(None, vec![Value::I32(0)])];
let options = VmOptions { purity: Purity::ArgumentsOnly, ..VmOptions::default() };
let run = Run::body(&body).args(&args).options(options);
assert!(matches!(run.explained(), Err(VmError::Impure(Impurity::HeapWrite))));
```

To learn which statics a call depends on, ask the run: with `VmOptions::record_statics` its
`VmReport::statics` lists every static field it read (a refused read included) and every type
it used in a way that initializes it, each with where the type's initialization stood:
`Initialization::Earlier` (started before the run), `ByThisRun`, or `NotStarted` (the run
went without it). Each type also says how the run used it (`TypeUsed::uses`): a method of it
entered, a static field of it read, written or addressed, an instance of it created. A
`beforefieldinit` type is initialized by a field access and not by a call, so that tells whether
the run is what initializes it. That is one run's answer; another path through the same method
may touch more.

A run of a bare body with no static store (`eval`, `Run::body` without `statics`) has nowhere
to keep a static write, so whatever its purity it gives no value, and reports
`Impurity::StaticWrite`, when a method it calls writes one.

## Capabilities — sandbox, override, trace

A `Vm` decides, per opcode, how a run handles it, and you install it through
`VmOptions::vm` (the default, `None`, is the plain interpreter — every opcode enabled). This
makes sandboxing *structural*: disable the opcodes untrusted IL must not use and it
cannot reach them. Three presets start a
`Vm`:

- `Vm::full()` enables every opcode; take some away with `disable`.
- `Vm::empty()` enables none; build an allow-list with `enable` and `enable_all`, so an opcode
  you didn't think of stays off.
- `Vm::sandbox()` is the ready-made allow-list of computation: arithmetic, constants, locals and
  arguments, branches, exception flow, type tests, and reads and writes of the arrays, objects
  and pointers the method was given. It has no way to invoke (`call`, `callvirt`, `calli`,
  `jmp`, `newobj`, a `constrained.` call, `ldftn`/`ldvirtftn`), to allocate (`newarr`,
  `localloc`, `box`, `initobj`) or to touch a static field. `Vm::sandbox().disabled()` lists
  what is off.

Disabling one opcode:

```rust
use hao::dotnet::il::{Emitter, OpCode};
use hao_vm::{Run, Value, Vm, VmError, VmOptions};

// int Double(int x) => x * 2;
let body = Emitter::build(|e| {
    e.ldarg(0);
    e.ldc_i4(2);
    e.op(OpCode::Mul);
    e.ret();
});

let vm = Vm::full().disable(OpCode::Mul);
let opts = VmOptions { vm: Some(&vm), ..VmOptions::default() };
// The run can't take the `mul`, so it folds nothing (and records the opcode in
// VmReport::missing). The OnMissing policy on VmOptions chooses whether
// `Run::explained` surfaces it as VmError::MissingCapability or bails quietly.
let args = [Value::I32(21)];
let out = Run::body(&body).args(&args).options(opts).explained();
assert!(matches!(out, Err(VmError::MissingCapability(OpCode::Mul))));
```

A handle installed with `Vm::override_op` gets the instruction, the frame's `Emulator` and a
`Ctx`: the frame's code, position and type arguments, and in `ctx.run` what the whole run
shares (its options, static store and report). `builtin_step(insn, emu, ctx)` is the built-in
handling, for a handle that wraps an opcode instead of replacing it.

## Debugging

A `DebugHook` set as `Host::debug` is called before every instruction of every frame with a
`Frame`: the method, call depth, instruction index, machine state and static store. It may
change any of them (editing the body gives the frame its own copy), and answers with a
`DebugAction`: go on, jump, or stop the run.

```rust
use hao::dotnet::il::OpCode;
use hao_vm::{DebugAction, DebugHook, Frame};

/// Stops the run when it reaches a multiplication.
struct StopAtMul;
impl DebugHook for StopAtMul {
    fn step(&self, frame: &mut Frame<'_>) -> DebugAction {
        match frame.body.instructions[frame.pc].opcode {
            OpCode::Mul => DebugAction::Stop,
            _ => DebugAction::Continue,
        }
    }
}
// Set `host.debug = Some(&StopAtMul)` in VmOptions; the stopped run's
// `Run::explained` is `Err(VmError::Stopped)`.
```

Because `builtin_step` is public, an override can *wrap* the built-in semantics (the decorator
pattern) rather than reimplement them — `Vm::override_op(op, |insn, emu, ctx| { /* … */
builtin_step(insn, emu, ctx) })` — and `Vm::inspect(f)` observes every instruction before it
runs, for tracing. `Vm::can_run(body)` is a pre-flight that refuses a body using a disabled
opcode up front.

## Intrinsics — change how BCL members behave

Every call, `newobj` and static-field read of a catalog BCL member goes through
`Host::intrinsics`, a `&dyn Intrinsics`. The default, `DefaultIntrinsics`, is what the
sections below describe; it reads environment values from an `EnvProvider`, files from a
`FileIo` and manifest resources from a `ResourceProvider`, each replaceable:

```rust
use hao_vm::{DefaultIntrinsics, EnvProvider, Host, VmOptions};

struct Windows;
impl EnvProvider for Windows {
    fn new_line(&self) -> String {
        "\r\n".into()
    }
}

let opts = VmOptions {
    host: Host {
        intrinsics: &DefaultIntrinsics::default().with_env(&Windows),
        ..Host::default()
    },
    ..VmOptions::default()
};
```

To model a member differently, or one the default doesn't, implement `Intrinsics`: answer
what you handle, pass the rest to a `DefaultIntrinsics`. An answer is an `Intrinsic`: a
`Value` to push, `Applied` (the handler did its own stack effect), `Unhandled` (the call
takes the unmodeled path and yields `Unknown`), `Unevaluable` (the run stops), or `Threw` with
a `Thrown` (`Thrown::new(exception)` for an exception the handler throws itself). An
`Unhandled` answer undoes whatever the handler popped or pushed, so a handler can take its
arguments first and decide after. The handler gets the whole stack; one that leaves it at a
depth the call's signature doesn't account for is not stopped, but recorded in
`VmReport::warnings`.

```rust
use hao::dotnet::entries::well_known::WellKnownField;
use hao::prelude::well_known::{EnvironmentMethod, WellKnownMethod};
use hao_vm::{DefaultIntrinsics, Intrinsic, IntrinsicCall, Intrinsics, Value};

struct BuildBox {
    default: DefaultIntrinsics<'static>,
}

impl Intrinsics for BuildBox {
    fn call(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        match method {
            WellKnownMethod::Environment(EnvironmentMethod::GetMachineName) => {
                Intrinsic::Value(Value::Str("build-box".into()))
            }
            _ => self.default.call(method, call),
        }
    }
    fn construct(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        self.default.construct(method, call)
    }
    fn static_field(&self, field: WellKnownField) -> Intrinsic {
        self.default.static_field(field)
    }
}
```

`IntrinsicCall` gives a handler the stack (`emu`), the callee `token`, its `signature()`,
its type arguments, and `pop_args()`. All of a BCL exception type's constructors read as one
`ExceptionConstructor { exception, kind }` (`ExceptionConstructor::try_from(method)`), so a
handler can treat every exception type alike.

A handler can call back into the run. `call.invoke_delegate(&delegate, &args)` runs a
delegate it was handed as its `Invoke` would: an in-module method's IL is interpreted, and a
BCL method reaches its intrinsic. `call.call_override(&receiver, method, &args)` runs the
receiver's in-module override of `Object.ToString`, `GetHashCode` or `Equals(object)`, or
answers `Invoked::NoOverride`. A callback shares the run's statics, step budget and call depth.
When it throws, the handler answers `Intrinsic::Threw` with the `Invoked::Threw` it got, and
the exception leaves the call as one thrown in IL would: a `catch` around the call takes it,
after the `finally` blocks inside the callback run. A callback's effects can't be undone, so
a handler that made one must not then answer `Unhandled`; doing so is recorded as
`VmWarning::UnhandledAfterCallback`.

A handler modeling a BCL member that calls the module's code (a comparer, a visitor, a
factory) reaches any method the same way: `call.call_method(method, receiver, &args)` runs the
method a token names, as a `call` would, and `call.call_virtual(method, &receiver, &args)`
runs the override the receiver's type has for it, as a `callvirt` would.

## Extern / P-Invoke hook

A `[DllImport]`/`extern` method has no IL, so a `call` to one can't be interpreted. Register an
`ExternHandler` on the `Host` to decide what such a call does — return a canned value, invoke a
native library you choose to load, or decline — and the VM core never links or calls native
code itself:

```rust
use hao_vm::{ExternCall, ExternHandler, ExternOutcome, Value};

struct Canned;
impl ExternHandler for Canned {
    fn call(&self, call: &ExternCall<'_>) -> ExternOutcome {
        match (call.library, call.entry_point) {
            ("kernel32.dll", "GetTickCount") => ExternOutcome::Value(Value::I32(42)),
            _ => ExternOutcome::Unknown,
        }
    }
}
// Set `host.pinvoke = Some(&Canned)` in VmOptions; with none (the default) a native
// call is unevaluable.
```

`ExternCall::args` holds the arguments in order. A `ref` or `out` argument is a pointer to a
one-element cell holding the variable's value: the handler reads and writes the cell
(`Value::ElemRef`), and what it leaves there is stored back to the local, argument, field or
static the call site passed.

To call the *real* library, enable the **`native` feature**: it bridges an `ExternCall` to the
[`native`](https://crates.io/crates/native) crate's runtime-signature FFI — and re-exports that
crate as `hao_vm::native`, so you depend on hao-vm alone. The one-call path is `call.call_native()`:
it marshals the arguments, loads the library, binds the function, calls it, and marshals the return,
so a handler never names the `native` crate:

```rust,ignore
impl ExternHandler for RealLibraries {
    fn call(&self, call: &ExternCall<'_>) -> ExternOutcome {
        // SAFETY: we mean to actually run this import's native library.
        match unsafe { call.call_native() } {
            Ok(value) => ExternOutcome::Value(value),
            Err(_) => ExternOutcome::Bail,
        }
    }
}
```

The pieces are also available separately: `call.native_signature()` / `call.native_args()` do the
pure marshalling (no I/O, any target), `call.native_function()` marshals and binds without calling,
and `value_from_native(&ret)` marshals a return value back. `call_native` / `native_function` need
`x86`/`x86_64`, where `native` can generate call stubs.

Numbers convert by the parameter's or return's own type. An integer argument is wrapped to the
parameter's width (`I32(-1)` is `255` for a `byte`, `0xFFFF_FFFF` for a `uint`), and a float is
narrowed to a `float` parameter. A returned integer is sign- or zero-extended by its type into
`I32` (up to 32 bits) or `I64`; a `uint` or `ulong` above the signed maximum keeps its bits. An
integer where a float is declared, or the reverse, is a `MarshalError`.

## Code of other assemblies

A call into another assembly (a game engine, a library) is an unmodeled call by default: its
arguments are consumed and its result is `Unknown`, and it stops the run when an argument is an
object it could change. Set `ExternalModules` on the `Host` and the run finds that method's
definition and interprets its IL, as it does the module's own. The same goes for the fields of
another assembly's types, and for a class deriving from one: its base constructor runs.

`LoadedDependencies` resolves through the dependencies hao loaded for the module. Load them with
their method bodies:

```rust,no_run
use std::path::Path;

use hao::dotnet::module::resolver::PathAssemblyResolver;
use hao::dotnet::module::ModuleLoadOptions;
use hao::Module;
use hao_vm::{Host, LoadedDependencies, VmOptions};

fn load(assembly: &Path, game_dir: &Path) -> hao::error::Result<Module> {
    let module = Module::from_path_no_resolve(assembly)?;
    let mut resolver =
        PathAssemblyResolver::for_game(game_dir).with_load_options(ModuleLoadOptions::default());
    module.load_dependencies(&mut resolver)?;
    Ok(module)
}

let options = VmOptions {
    host: Host { external: Some(&LoadedDependencies::LIBRARIES), ..Host::default() },
    ..VmOptions::default()
};
```

- The catalog's models come first: a BCL member the interpreter models keeps its model.
- `LoadedDependencies::LIBRARIES` leaves the base class library to the models. The BCL's own IL
  reads fields the modeled values don't have (a string's `_firstChar`) and leans on runtime
  internals, so running it mostly stops where an unmodeled call would have carried on.
  `LoadedDependencies::ALL` runs it anyway.
- A method with no IL (an internal call, an abstract method) stays an unmodeled call. A P/Invoke
  goes to the `ExternHandler`, as one in the module does.
- Engine code that reaches native code stops there: with the engine's assemblies loaded, a run
  can stop inside an engine call that would otherwise be passed over with an `Unknown` result.

Implement `ExternalModules` yourself to choose which assemblies run, or to answer from modules
loaded some other way.

Code found this way runs under the run's rules, as the module's own does: its steps, calls and
allocations count against the same `VmLimits`, a `Purity::ArgumentsOnly` run stops when it
writes a static or storage the run was handed, or reads a static that can change, and under a
`Vm` that disables `call` and `newobj` (`Vm::sandbox()`) there is no way into it. A `RunCache`
shared between runs keeps what the hook found; a run under a different hook looks members up
again, and `RunCache::clear` is for a hook whose answers changed.

## Objects

The interpreter models in-module reference types: `newobj` allocates an instance and runs
its constructor, `ldfld`/`stfld` read and write instance fields, and `call`/`callvirt`
dispatch instance methods with the receiver as argument 0. Instances share storage (`Rc`),
so mutating a field through one reference is visible through every alias — a decoder's
object state survives across the calls that build and then read it.

An in-module struct is a value: assigning it (`stloc`, `starg`, `stfld`, `stelem`, `stobj`),
passing it by value or boxing it stores a copy, while `ldloca`/`ldarga`/`ldflda`/`ldelema`
reach it in place. `ldobj`/`stobj`/`cpobj` read and write a value of the token's type through
any of those pointers, or a static field's address (`ldsflda`). `unbox` gives a pointer into a
box: a boxed struct's fields can be read and written in place, a boxed scalar only read.
`constrained. T` calls run as the runtime makes them: on the object for a reference `T`, on the
value in place when the value type implements the method, and on a box of it otherwise
(`ToString` on an `int`).

Raw memory is a block of bytes: `localloc` allocates one (`stackalloc`), bounded by the
array-length limit, and a pointer into it, or into a byte array (`fixed (byte* p = buffer)`),
moves with pointer arithmetic. `ldind`/`stind`/`ldobj`/`stobj` through it read and write
little-endian at their width, and `cpblk`/`initblk` copy and fill. Reading or writing outside
the block, or reading a byte not known, stops the run.

```rust
use hao_vm::{Run, Value};

// `caller` interprets `Counter c = new Counter(40); c.Inc(); c.Inc(); return c.Get();`
// over an in-module class — see examples/objects.rs for the full module build.
fn count(caller: &hao::dotnet::entries::Entry<hao::dotnet::entries::Method>) {
    let result = Run::method(caller).value();
    assert_eq!(result, Some(Value::I32(42)));
}
```

A `callvirt` runs the override for the receiver's own type. It is found through the receiver's
base types (a generic one too, as in `class Leaf : Mid<int>`), its interface implementations (by name or by explicit `.override`) and the slots a
`newslot` method starts. That includes an in-module override of a BCL virtual, such as
`ToString` or `Exception.Message`.

Delegates and function pointers work too. `ldftn` and `ldvirtftn` take a method's address
(`ldvirtftn` resolves the receiver's override), and `newobj` of a delegate type over it builds
the delegate. A delegate's `Invoke`, and `calli` on a pointer, run as a direct call of the
method it holds, with the delegate's target as `this` for an instance method. So a delegate
reaches an in-module method, a modeled BCL method or the unmodeled-call fallback, like a
direct call.

`Delegate.Combine` and `Remove` work as .NET's do, so an event's compiler-made `add_X` and
`remove_X` accessors (a `Combine` in an `Interlocked.CompareExchange` loop) run. A combined
delegate's `Invoke` calls each delegate in order and returns the last result; a throw stops
the rest. `Remove` drops the last run of the removed delegate's list, gives back the source
itself when nothing matches, and gives `null` once none are left. `Combine(null, d)` is `d`.
Delegates of different types throw `ArgumentException`. Equality compares the lists
(method and target), and `GetInvocationList`, `Target`, `Method`, `GetType()` and casts to
the delegate type, `MulticastDelegate` and `Delegate` are known. A handler's
`invoke_delegate` callback calls a combined delegate's methods the same way.

## Collections

`List<T>`, `Dictionary<K,V>`, `HashSet<T>`, `Queue<T>` and `Stack<T>` are modeled as native
objects: construction, the common mutators and queries, `foreach` (including `List<T>`'s struct
enumerator called through `&local`), and `TryGetValue`'s `out` write. Elements compare by the
CLR's default equality. An in-module class that overrides `Equals` is compared by running its
overrides, as .NET does. A dictionary or set asks the element's `GetHashCode` once, then the
stored element's `Equals` for each stored element with the same hash. A list asks each stored
element's `Equals` in turn. When equality can't be decided (an unknown value, a struct, a class
that overrides `Equals` but not `GetHashCode`, or one that implements `IEquatable<T>`), the run
stops rather than guess. A missing key throws `KeyNotFoundException`, as in .NET. Other misuse
that would throw (a duplicate `Add`, an empty `Pop`, or modifying a collection while enumerating
it) stops the run.

An in-module class that derives from a modeled BCL type (`class Bag : Dictionary<string, int>`)
builds that base when its constructor calls the base constructor. The base type's members
(`Add`, the indexer, `Count`) work on it, the class's own fields and overrides stay its own, and
the instance can be passed where a collection is read (`foreach`, a Linq operator).

`List<T>`'s delegate members (`Find`, `FindIndex`, `FindAll`, `Exists`, `TrueForAll`,
`RemoveAll`, `ForEach`, `ConvertAll`) call their delegate on the elements in .NET's order.
`List<T>.Sort` and `Array.Sort` with a `Comparison<T>` run .NET's introspective sort: the same
comparisons happen in the same order. Elements the comparison calls equal end up where .NET puts
them, even though that sort isn't stable. An exception from the comparison comes out as .NET's
`InvalidOperationException`, after the comparison's own `finally` blocks have run. `Sort()` with
no argument uses the default order (see [Linq](#linq)).

A collection a method returns can be read back from Rust:

```rust
use hao_vm::{List, Value};

fn items(result: Option<Value>) -> Option<Vec<Value>> {
    match result {
        Some(Value::Native(list)) => list.with(|l: &List| l.items.clone()),
        _ => None,
    }
}
```

## Linq

`Where`, `Select`, `OrderBy`, `OrderByDescending`, `ThenBy` and `ThenByDescending` are
deferred, as in .NET: they make a query, and its lambdas run while something enumerates it. A
`foreach` over `src.Where(p).Select(f)` calls `p`, then `f` for an element `p` keeps, then runs
the loop body, element by element. A change to `src` made before the loop starts is seen.
`OrderBy` reads its whole source when first enumerated, computes every key (all first keys, then
all second keys), and sorts stably. Keys compare as `Comparer<T>.Default` does: numbers by value
and type, `null` first, and strings in culture order (digits before letters, case ignored, then
lowercase first). That order is modeled for ASCII letters and digits, and a key with any other
character stops the run.

`Reverse`, `Skip` and `Take` are deferred too: `Reverse` reads its whole source when first
enumerated, then yields it backwards, and `Take` stops reading once it has its count. `Skip` and
`Take` of a query with a `Where` or `Select` stop the run, since .NET's partitions can skip the
selector for the elements they drop.

`ToList`, `ToArray`, `ToDictionary`, `Count`, `LongCount`, `Any`, `All`, `Contains`, `First`,
`FirstOrDefault`, `Min`, `Max` and `Sum` (of `int`, `long` and `double`) run the query as far as
they need: `First` and `Contains` stop at the first match. `Count()` and `Any()` take the
shortcuts .NET takes: `Count()` of an ordering (or a reversal) doesn't compute its keys, unless a
`Where` or `Select` after it sees the elements in order, and `Any()` without a `Where` reads only
the source's length. `Min` and `Max` compare as `Comparer<T>.Default` does, skipping `null`s of a
reference type. `Last`, `LastOrDefault`, `ElementAt` and `ElementAtOrDefault` read a sequence
that runs no lambda; over a query with one they stop the run, since .NET calls a `Select`'s
selector only for the element it returns and tests a `Where` from the end.

`First`, `Last`, `Min` and `Max` of nothing throw `InvalidOperationException` ("Sequence contains
no elements"), `ElementAt` past the end throws `ArgumentOutOfRangeException`, and an exception
thrown inside a lambda leaves the operator for the caller's `catch`. A `long` `Sum` that
overflows stops the run (.NET sums arrays in vector lanes, which can pass an overflow a
sequential sum throws on).

## Threading

A run is single-threaded:
- `Interlocked` (`Increment`, `Decrement`, `Add`, `Exchange`, `CompareExchange`, `Read`) and
  `Volatile.Read`/`Write` are plain reads and writes through their `ref` argument. That argument
  can be a local, an array element, a field, or a static field's address (`ldsflda`).
- `Monitor.Enter`/`TryEnter` always acquire the lock, and set a `ref bool lockTaken`.
- `Thread.Sleep`, `SpinWait` and the memory barriers do nothing.

`lock (null)` stops the run, because .NET throws there.

## Static fields of the BCL

An `ldsfld` of a well-known BCL field reads its value: `String.Empty`, `Boolean.TrueString`/
`FalseString`, `BitConverter.IsLittleEndian`, `IntPtr.Zero`/`UIntPtr.Zero`, `Type.EmptyTypes`,
`decimal.Zero`/`One`/`MinusOne`/`MinValue`/`MaxValue`, `DateTime.MinValue`/`MaxValue`/`UnixEpoch`,
`TimeSpan.Zero`/`MinValue`/`MaxValue` and `Guid.Empty`.
A static field of any other type outside the module reads as unknown, as an unmodeled call's
result does. Neither needs a static store, so pure evaluation reads them too.

## Casts

`castclass` and `isinst` decide from the value's own type. A string is a `System.String`. An
in-module object's type is walked through its base types and interfaces. An array matches
`System.Array` and an array type with the same element type. `castclass` hands back its operand,
and so does `isinst` on a match; otherwise `isinst` gives `null`.

A cast that fails throws `InvalidCastException`. A run stops on a cast whose answer depends on
a type the VM can't see, such as a BCL interface. An unknown value passes through
`castclass` as unknown, the same assumption the VM makes about the results of unmodeled calls.

## Boxing

`box T` makes a box: a non-null object that remembers `T`. So `object o = 0;` is not `null`, and
`isinst` tells a boxed `int` from a boxed `char` or `bool`, as the runtime does. `unbox.any`
gives the value back when the box holds that type, or an enum's underlying type (the runtime
allows both). It throws `InvalidCastException` for any other type, and `NullReferenceException`
for `null`. A `decimal`, `DateTime`, `TimeSpan` or `Guid` boxes the same way. A boxed primitive renders by its
own type through `ToString`, `String.Format`,
`Concat(object)` and `StringBuilder.Append(object)`, and `Convert.ToInt32(object)` and the like
read it the same way.

A box is never folded to a constant, because it can't be loaded with one instruction.

`==` on references (`ceq`, `beq`, `bne.un`) compares identity, as the runtime does: a box is
itself, but two boxes of `1` are different objects, and `o != null` (`cgt.un` against `null`)
holds for any box, array or object. Two strings don't fold, since whether they are one object
depends on interning.

## Generics

A generic method runs under the type arguments of its call: those of its method spec
(`Default<int>()`) for `!!0`, and for `!0` those of its declaring type, taken from the receiver
object (`new Box<int>()` remembers `int`) or from the type the call names (`Box<int>::Get`). A
type argument passed on from a generic caller is the caller's own (`Unwrap<T>(Box<T> b)` called
as `Unwrap<long>` gets `long`). So `default(T)`, `initobj`, `box`, `unbox.any`, `isinst`,
`castclass`, `newarr`, `sizeof` and `constrained.` on `!0`/`!!0` act on the real type, an unset
field of type `T` reads as that type's zero, and a BCL call on `List<T>` reaches its intrinsic
as a call on `List<int>`. A frame's arguments are in `Ctx::generics` (an `Instantiation`), and
`Run::instantiation` runs a generic method directly under arguments you give:

```rust
use hao::dotnet::il::{Emitter, MemberToken};
use hao::dotnet::entries::TypeSpec;
use hao::prelude::*;
use hao_vm::{Instantiation, Run, Value};

// static T Default<T>() { T t = default; return t; }
let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
let holder = module.add_static_class("Demo", "Holder").unwrap();
let mut sig = MethodSig::new_static(TypeSig::MVar(0), vec![]);
sig.generic_param_count = 1;
let t = MemberToken::TypeSpec(Entry::new(TypeSpec {
    signature: TypeSig::MVar(0),
    custom_attributes: Vec::new(),
}));
let default = holder.add_method(Method::public_static("Default", sig).with_body(
    Emitter::build(|e| {
        let local = e.declare_local(TypeSig::MVar(0));
        e.ldloca(local).initobj(t).ldloc(local).ret();
    }),
));
default.add_generic_param(GenericParam::new(0, "T"));

// Default<long>()
let long = Instantiation::new(vec![], vec![TypeSig::INT64]);
let zero = Run::method(&default).instantiation(long).value();
assert_eq!(zero, Some(Value::I64(0)));
```

Each instantiation of a generic type has statics of its own, as in .NET: `Guard<int>.K` and
`Guard<string>.K` are two values, and `Guard<int>`'s static constructor runs once, under
`T` = `int`, apart from `Guard<string>`'s. `StaticStore::get_in`/`set_in` read and write one
instantiation's static, and `StaticField` names it.

## Exceptions

`try` blocks work as in the runtime. A `throw` goes to the innermost `catch` whose type the
exception is, or whose filter accepts it. The `finally` and `fault` blocks of the regions it
leaves run first, innermost first. `leave` runs the `finally` blocks it exits, and `rethrow`
throws the caught exception again. An exception no handler of a method catches leaves it for the
caller's handlers.

As in the runtime, this happens in two passes across calls: the callers' handlers, filters
included, are searched before any `finally` block of the methods the exception left runs. So a
caller's filter sees the state from before a callee's `finally` changed it. Two cases differ
from the runtime and stop the run instead:
- a `finally` block run in the second pass throws an exception out of its own method;
- an exception leaves a method that was passed a `ref` to a caller's local, while that method
  still has `finally` blocks to run.

BCL exceptions are modeled: `new InvalidOperationException("…")`, `Exception.Message`, and the
hierarchy a `catch (ArgumentException)` matches against. An in-module exception type keeps the
message its base constructor got. The runtime's own faults throw too: a failed cast, `throw
null`, integer division by zero, overflow in checked arithmetic and conversions, a field,
virtual call or array element of `null` (`NullReferenceException`), and an array index out of
range (`IndexOutOfRangeException`).

`catch (Exception)` and `catch (object)` take any exception, even one whose value the VM doesn't
know, such as the result of an unmodeled call. A more specific `catch` stops the run on such an
exception, since the VM can't tell whether it matches. An exception nothing catches makes
`Run::explained` return `VmError::Threw { description, exception }`: its description
(`System.InvalidOperationException: boom`) and the exception value itself, which
`VmReport::thrown` and `VmReport::exception` hold as well. `VmError` implements
`std::error::Error`.

## Math and conversions

`Math` covers `Max`, `Min`, `Abs`, `Sign`, `Clamp`, `DivRem`, `BigMul`, `Floor`, `Ceiling`,
`Truncate`, `Sqrt` and `Round` (with digits and `MidpointRounding`), with their `decimal`
overloads (see [Decimals, dates, time spans and GUIDs](#decimals-dates-time-spans-and-guids)). `Convert` covers the
checked integer, `char`, `bool`, `float` and `double` conversions (text parsed as `Double.Parse`
does), plus base 2/8/16 text and base64, including the offset/length and `char[]` overloads.
`BitConverter` covers `GetBytes`, the `To*` readers, `ToString(byte[])` and the
`DoubleToInt64Bits` family. `System.Numerics.BitOperations` covers counts, `Log2` and
rotations.

Operands are read by the overload's parameter types, so `Math.Max(uint, uint)` compares
unsigned and `BitConverter.ToUInt16` gives 65534 where `ToInt16` gives -2. A run stops where
.NET would throw (`Abs(int.MinValue)`, an out-of-range `Convert`, `ToChar(double)`), and
where runtimes disagree:
- `Max`/`Min` of `0.0` and `-0.0`;
- `Pow`, unless the result is an exact integer within 2^53;
- any operation that would expose a NaN's bits.

## Strings

`String` covers:
- searching: `IndexOf`, `LastIndexOf`, `StartsWith`, `EndsWith`, `Contains`;
- editing: `Substring`, `Insert`, `Remove`, `Replace`, `PadLeft`/`PadRight`,
  `Trim`/`TrimStart`/`TrimEnd`, `ToUpper`/`ToLower`;
- building: `Split` (with `StringSplitOptions`), `Join`, `Concat`, and composite `Format`
  (`{0,-8}`).

`StringBuilder` covers its `Append` overloads, `AppendFormat`, `AppendLine`, `Insert`, `Remove`,
`Replace`, `Length`, its indexer and `ToString`. Interpolated strings (`$"..."`) are supported
too.

A string value is a `VmString`: shared, immutable UTF-16 code units, as in .NET. Indices and
lengths count code units, `Length` and the indexer are constant-time, and a string may hold half
of a surrogate pair (`s.Substring(1)` of an emoji), which a Rust `String` can't. Each call's declared parameter types
pick its overload, and they also decide how a value prints: an `I32` on the stack might be an
`int`, a `char`, a `bool` or a `uint`.

An in-module object whose class overrides `ToString` renders by running the override, in the
order .NET calls it. `Concat` and `Join` go left to right, and `Format` follows the order its
placeholders name the arguments. This covers `String.Concat`, `Join`, `Format`,
`StringBuilder.Append(object)` and `AppendFormat`, `Convert.ToString(object)` and string
interpolation.

A run stops instead of guessing when it reaches any of these:
- An object whose class implements `IFormattable` or `IConvertible`, which .NET's formatting calls
  instead of `ToString()`; a generic type's instance; an unboxed struct passed as a generic `T`;
  or an enum or struct of another assembly. A boxed primitive formats as its type does, a boxed
  in-module enum as `Enum.ToString()` does (`[Flags]` included), and any other in-module object
  without a `ToString` override as its type's name.
- A culture-sensitive comparison (the default for `IndexOf(string)`, `StartsWith` and `EndsWith`)
  on text that culture rules treat differently from ordinal. That means control characters,
  which ICU ignores, and `-` or `'`, which .NET Framework weights specially. Printable ASCII
  otherwise compares exactly.
- Case mapping of non-ASCII text.
- Parsing or formatting with a string that holds a lone surrogate.

## Numbers and characters

Every integer type (`SByte`/`Byte`, `Int16`/`UInt16`, `Int32`/`UInt32`, `Int64`/`UInt64`)
supports `Parse` and `TryParse`, including the `NumberStyles` overloads for white space, a
leading sign and hex. They also support `ToString` with the standard `D`, `X` and `G` formats.
`Double` and `Single` support `Parse`/`TryParse` (white space, sign, decimal point, exponent, and
`Infinity`/`NaN` in any case), `ToString` in its shortest round-trip form (`""`, `G`, `R`) and
fixed point (`F[n]`), and `IsNaN`, `IsInfinity`, `IsPositiveInfinity`, `IsNegativeInfinity`,
`IsFinite` and `IsNegative`. `Boolean` supports `Parse`, `TryParse` and `ToString`. `TryParse`
writes its `out` argument back to the caller's local.

`Char` supports `IsDigit`, `IsLetter`, `IsLetterOrDigit`, `IsWhiteSpace`, `IsUpper`, `IsLower`,
`IsControl`, `IsNumber`, `IsPunctuation`, `IsSymbol`, `IsSeparator`, `IsHighSurrogate`,
`IsLowSurrogate`, `ToUpper`, `ToLower`, `ToString`, `GetNumericValue`, `ConvertToUtf32` and
`ConvertFromUtf32`. The control and surrogate tests are exact for every code unit.

Formatting and parsing follow the invariant culture. A run stops instead of guessing when it
reaches any of these:
- a failed `Parse`, which throws in the CLR;
- a culture-dependent format such as `N0`, or a custom pattern;
- a `NumberStyles` flag that isn't modeled, such as thousands separators or currency;
- a floating-point `ToString` that .NET writes with an exponent (`1E+17`, `1E-05`), or with a
  precision on `G`;
- the sign of a NaN (`IsNegative`), which depends on how the runtime produced it;
- `Char` classification or case mapping of a non-ASCII character, which .NET decides by
  Unicode category.

The floating-point text is checked against the installed .NET runtime
(`tests/float_text_dotnet.rs`).

## Decimals, dates, time spans and GUIDs

`decimal`, `DateTime`, `TimeSpan` and `Guid` are values (`Value::Bcl(BclValue)`), copied on assignment
like the structs they stand for. A local of any of them starts at its `default`, and a
constructor works as `newobj` or on the local's address, as C# calls it. A `decimal` literal
works too: C# emits it as `new decimal(lo, mid, hi, isNegative, scale)` or a read of
`decimal.Zero`/`One`/`MinusOne`.

`decimal` arithmetic, comparison, rounding (`Round` with places and `MidpointRounding`,
`Floor`, `Ceiling`, `Truncate`), the conversions to and from the integer types, `double` and
`float`, `GetBits`, `GetHashCode` and `Parse`/`TryParse` (the invariant culture's
`NumberStyles.Number`) match .NET 9 result for result, scales included: `1.10m + 2.205m` is
`3.305`, `10m / 4` is `2.5`, `4.00m / 2` is `2.00`, and `(decimal)(1.0 / 3)` keeps 15 digits.
Past the range they throw `OverflowException`, and dividing by zero `DivideByZeroException`.
`ToString()` writes every place of the scale; a format other than `G` depends on the culture,
so its text is unknown.

For dates and spans: Their constructors, components,
`Add…`/`Subtract`, operators, `Compare`/`Equals`/`GetHashCode`, `DaysInMonth`/`IsLeapYear`,
`ToBinary`/`FromBinary`, `SpecifyKind` and `ToLocalTime`/`ToUniversalTime` of `DateTime` and
`TimeSpan` compute what .NET 9 computes, down to how `AddDays(1.5)` truncates and which
exception a date out of range throws.

The clock comes from the `EnvProvider`: `utc_now_ticks` for `UtcNow`, and
`local_utc_offset_ticks` for `Now`, `Today` and the conversions. Their defaults,
2000-01-01T00:00:00Z and an offset of 0, keep a run repeatable.

Formatting writes what doesn't depend on the culture: `TimeSpan`'s constant format (`c`, and
`ToString()`), its custom formats, `DateTime`'s `o`, `s`, `u` and `R` formats, and custom date
formats built from numbers (`yyyy-MM-dd HH:mm:ss.fff`, with the invariant `:` and `/`). The
culture's own patterns (`DateTime.ToString()`, `"d"`, `"G"`), month and day names and AM/PM give
an `Unknown` string, and the run goes on. A format .NET rejects throws `FormatException`.

A `Guid` holds its 16 bytes in `ToByteArray`'s order. Its constructors (from a string, bytes,
or the integer groups), `Parse`/`TryParse` of the `D`, `N`, `B`, `P` and `X` forms,
`ToString` in each of them, `ToByteArray`, `CompareTo` (the groups as unsigned numbers),
`Equals` and `GetHashCode` give what .NET 9 gives. `NewGuid` asks the `EnvProvider`'s
`new_guid(sequence)`, where `sequence` counts the GUIDs made since the static store was
created, so each call differs and a run repeats; by default it is a version-4 GUID holding
`sequence + 1`.

Each member is a pure function of its inputs, so an unknown value gives an unknown result and
the run goes on until something depends on it.

## Types

`typeof(T)` (`ldtoken` + `Type.GetTypeFromHandle`) and `GetType()` give a `System.Type` value,
`Value::Type(RuntimeType)`. The runtime keeps one object per type, so two of the same type
are the same reference: `a.GetType() == typeof(Foo)` is known, and a `Type` keys a
`Dictionary`. Inside a generic method, `typeof(T)` is the argument the call made `T`.
`GetType()` knows an in-module object's type (with a generic instance's arguments), a string,
an array, a boxed value, a `decimal`/`DateTime`/`TimeSpan`/`Guid`, a `double` and an
exception the runtime threw; `null.GetType()` throws `NullReferenceException`.

Its members give what .NET 9 gives:
- `Name`, `FullName`, `Namespace` and `ToString()`, e.g. `Game.Outer+Inner`, ``Box`1[T]`` for a
  definition and ``Box`1[System.Int32]`` for an instance. A constructed generic's `FullName`
  carries assembly versions, so it is unknown.
- `BaseType` and the `IsClass`/`IsValueType`/`IsEnum`/`IsInterface`/`IsAbstract`/`IsSealed`/
  `IsArray`/`IsGenericType`/`IsGenericTypeDefinition` flags, plus `GetElementType`.
- `GetGenericTypeDefinition`, `GetGenericArguments`, `MakeGenericType` and `MakeArrayType`,
  with .NET's exceptions for a non-generic type and the wrong number of arguments.
- `IsAssignableFrom`, `IsSubclassOf` and `IsInstanceOfType`, by the walk `isinst` uses.

Another assembly's type answers only what its name tells (a BCL type's base or interfaces
aren't loaded); the rest is unknown. So is `GetHashCode`, which differs from run to run.
Reflection lookups (`GetMethod`, `GetField`, `Assembly`) aren't modeled.
`Activator.CreateInstance(type)` and `CreateInstance<T>()` run an in-module class's
parameterless constructor, and give a value type's default.

## Tasks and async methods

An async method runs as .NET runs it with no synchronization context. Its stub's
`AsyncTaskMethodBuilder.Start` runs the state machine's `MoveNext` up to the first await that
isn't done. Awaiting a finished task carries straight on, so a chain that completes
synchronously returns a finished `Task` with its result. An await that isn't done parks the
machine on the task and the method returns its unfinished task. Completing that task
(an awaited async method finishing, `TaskCompletionSource.SetResult`) resumes it inline,
before the completing call returns. A struct state machine is resumed through a box that
shares its fields, as .NET boxes it on the first suspension.

`Task.Delay(n > 0)` and `Task.Yield()` wait on time and the scheduler, which a run doesn't
have: a method awaiting one stays suspended and the run goes on. Blocking on an unfinished
task (`Result`, `Wait()`, an awaiter's `GetResult`) would wait forever, so the run stops there.

`Task.FromResult`, `FromException`, `FromCanceled`, `CompletedTask`, `Delay(0)`, the
`IsCompleted`/`IsFaulted`/`IsCanceled`/`Status` members, `ConfigureAwait` and
`TaskCompletionSource<T>` (`SetResult`, `SetException`, `SetCanceled` and their `TrySet`
forms) give what .NET 9 gives. An awaiter's `GetResult` rethrows a faulted task's exception
itself, while `Result` and `Wait()` throw an `AggregateException`. An async method that throws
an `OperationCanceledException` ends canceled, not faulted, and awaiting it rethrows that same
exception; awaiting a task canceled any other way throws a new `TaskCanceledException`. An
awaiter the VM doesn't model (an engine's signal awaiter) has an unknown `IsCompleted`, so the
run stops at the branch on it. `ValueTask`, `WhenAll`/`WhenAny`, `ContinueWith` and `Task.Run` aren't modeled.

## Running a decoder with shared static state

[`Run::statics`] runs a method against a persistent static-field store, so a type's
`.cctor` can populate a buffer that a later call reads back. That is what cracks an
obfuscator's string decryption: run the cctor to fill the backing array, then interpret
`Decrypt(id)` — including its `InitializeArray`, `MemoryStream`, `Encoding.GetString` and
the in-module decompressor object it drives — to recover each literal. The store keeps each
instantiation of a generic type's statics apart (see [Generics](#generics)).

Run the `.cctor` yourself into the store, or set `VmOptions::init_types` and a type is
initialized as .NET initializes it: its static constructor runs the first time a run reads or
writes one of its statics or runs one of its methods, once per store, and a constructor that
throws makes each later use throw `TypeInitializationException`. Without either, a static no
one wrote reads as `Unknown`.

Runs of one module repeat the same metadata lookups: which BCL method a call names, where a
member reference points, which override a `callvirt` reaches. A [`RunCache`] handed to each
run keeps the answers, so the second run of a decoder doesn't look them up again:

```rust
use hao::dotnet::il::{Emitter, OpCode};
use hao_vm::{Run, RunCache, StaticStore, Value};

// static int Decode(int id) => id ^ 0x5A;
let body = Emitter::build(|e| {
    e.ldarg(0).ldc_i4(0x5A).op(OpCode::Xor).ret();
});
let mut statics = StaticStore::new();
let mut cache = RunCache::new();
let decoded: Vec<_> = (0..3)
    .map(|id| {
        let args = [Value::I32(id)];
        Run::body(&body).args(&args).statics(&mut statics).caches(&mut cache).value()
    })
    .collect();
assert_eq!(decoded[1], Some(Value::I32(0x5B)));
```

The cache describes the module's metadata as the runs found it. Rewriting a method's body
between runs is fine; after adding or removing types, members or references, call
`RunCache::clear`.

## Decompression (`compression` feature)

An obfuscator that stores a compressed blob and inflates it at runtime folds the whole
decode. A `DeflateStream` or `GZipStream` opened in `Decompress` mode over a known byte
source is modeled at `newobj` time as a read-only stream over the *inflated* bytes (from the
source's current position, so a header read first is skipped), so
`new DeflateStream(new MemoryStream(blob), Decompress).CopyTo(out)` followed by
`out.ToArray()` collapses to the concrete decompressed `byte[]`. Inflation uses `flate2`'s
pure-Rust `miniz_oxide` backend, so the `compression` feature still builds for `wasm32`. The
write side (`Compress` mode) is not modeled.

## Hashing (`hashing` feature)

`SHA256`/`SHA1`/`MD5` over a known buffer fold to the concrete digest — an integrity
check or key-derivation step that hashes a constant resolves statically. Both the static
`SHA256.HashData(bytes)` shortcut and the `SHA256.Create().ComputeHash(bytes)` instance pair
are modeled (`Create` yields a native hash object carrying the algorithm, which the inherited
`HashAlgorithm.ComputeHash` reads back). The digests come from the pure-Rust RustCrypto
crates, so this feature also builds for `wasm32`. Block ciphers (`Aes`, `ICryptoTransform`)
are not modeled.

## Rust values as arguments

`IntoVmValue` turns a Rust scalar or string into a `Value`. `IntoVmObject` turns a struct
deriving `hao::dotnet::bind::DotnetObject` into an object of the .NET type it mirrors,
resolved in a module, and `ObjectBuilder` builds one field by field:

```rust
use hao::dotnet::bind::DotnetObject;
use hao_vm::{IntoVmObject, Run, Value};

#[derive(DotnetObject)]
#[dotnet(name = "Demo.Counter")]
#[allow(non_snake_case)]
struct Counter {
    N: i32,
}

// `module` holds `Demo.Counter { int N { get; } }`, and `get_n` is its getter — see
// examples/object_input.rs for the full module build.
fn read_back(module: &hao::Module, get_n: &hao::dotnet::entries::Entry<hao::dotnet::entries::Method>) {
    let counter = Counter { N: 42 }.into_vm_object(module).unwrap();
    assert_eq!(Run::method(get_n).args(&[counter]).value(), Some(Value::I32(42)));
}
```

## Features

| feature       | default | adds                                                                  |
|---------------|---------|-----------------------------------------------------------------------|
| `std-fs`      | yes     | `StdFileIo`, a `FileIo` over `std::fs` a host can hand the run          |
| `compression` | yes     | `DeflateStream`/`GZipStream` decompression (`flate2`)                   |
| `hashing`     | yes     | `SHA256`/`SHA1`/`MD5` digests (RustCrypto)                              |
| `native`      | no      | `pinvoke_native`: marshal an `ExternCall` into the `native` crate       |
| `reflect`     | no      | `facet::Facet` on the report, error and option types (`VmReport`, `VmWarning`, `Limit`, `OnMissing`, `Purity`, …), for a host with a reflection-based runtime |

## Examples

Runnable, each building its module in memory with `hao`:

- `cargo run -p hao-vm --example evaluate` — abstract emulation and concrete interpretation.
- `cargo run -p hao-vm --release --example corpus -- <assembly.dll>` — run every method of an
  assembly on default arguments, sandboxed, and rank why runs stop: a measured list of what to
  model next. An abstract type's methods run on a concrete subclass, and a throw that goes away
  when the inputs are `Unknown` is listed apart, as caused by the made-up inputs.
  `--method Type::Name` prints one method's report. `--game-dir <dir>` loads the assembly's
  dependencies from a game's install directory and runs their code too.
- `cargo run -p hao-vm --example objects` — construct, mutate and read an in-module object.
- `cargo run -p hao-vm --example object_input` — pass an object as an argument, built with
  `ObjectBuilder`, from an `ObjectState`, and from a `#[derive(DotnetObject)]` struct.
- `cargo run -p hao-vm --example bind_vm` — run a method that constructs and updates a
  `#[derive(DotnetObject)]` type.
- `cargo run -p hao-vm --example capabilities` — sandbox by disabling opcodes, override/trace an
  opcode, and resolve a P/Invoke through an `ExternHandler` (add `--features native` to see
  `ExternCall` marshalled into the `native` crate).
- `cargo run -p hao-vm --features native --example native_call` — interpret a method that calls a
  **real** libc function (`int abs(int)`) through the P/Invoke hook (Linux, x86/x86_64).

## Layout

| module       | role                                                                  |
|--------------|-----------------------------------------------------------------------|
| `interp`     | the interpreter: `Run`, `VmOptions`, `VmLimits`, `VmReport`, `VmError`, `RunCache` |
| `emul`       | the `Emulator`: one frame's machine state, and the single-instruction emulator |
| `value`      | the [`Value`] model (scalars, strings, arrays, objects, pointers, delegates, BCL values) |
| `vm`         | the `Vm` of per-opcode handles — sandbox, override, trace             |
| `purity`     | pure runs: stop on unmodeled calls, effects, environment reads, and (`ArgumentsOnly`) on state that outlives the run |
| `debug`      | the `DebugHook` a debugger is built on                                |
| `pinvoke`    | the `ExternHandler` hook for native (`[DllImport]`) calls             |
| `pinvoke_native` | marshals an `ExternCall` into the `native` crate, to make the real call (`native` feature) |
| `external`   | the `ExternalModules` hook that runs the code of other assemblies     |
| `convert`    | Rust values as VM arguments (`IntoVmValue`, `IntoVmObject`)           |
| `intrinsics` | the BCL members modeled directly, one submodule per .NET namespace, behind the `Intrinsics` trait (crate-internal) |
| `opcodes`    | opcode classification (crate-internal)                                |

To teach the interpreter a new BCL member, model it in the `intrinsics::default` submodule of
its namespace, keyed on `hao`'s well-known method catalog (never a name string); a host can do
the same from outside by implementing `Intrinsics` (see
[Intrinsics](#intrinsics--change-how-bcl-members-behave)).

[`Value`]: https://docs.rs/hao-vm/latest/hao_vm/enum.Value.html
[`eval`]: https://docs.rs/hao-vm/latest/hao_vm/fn.eval.html
[`Run`]: https://docs.rs/hao-vm/latest/hao_vm/struct.Run.html
[`Run::statics`]: https://docs.rs/hao-vm/latest/hao_vm/struct.Run.html#method.statics
[`RunCache`]: https://docs.rs/hao-vm/latest/hao_vm/struct.RunCache.html
