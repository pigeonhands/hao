# hao-vm

[![crates.io](https://img.shields.io/crates/v/hao-vm.svg)](https://crates.io/crates/hao-vm) [![docs.rs](https://img.shields.io/docsrs/hao-vm)](https://docs.rs/hao-vm) [![license](https://img.shields.io/crates/l/hao-vm.svg)](https://github.com/pigeonhands/hao)

A sandboxed static .NET IL evaluator built on [`hao`](../hao). It interprets a method
body *without any runtime*: it never calls the real target, touches the real heap, or starts
a thread. It exists to fold constants, resolve branch conditions, and run the self-contained
decoders that obfuscators emit — so a `ldc.i4 id; call Decrypt` collapses to the string it
returns, statically.

It depends on nothing but `hao`, so it builds for `wasm32` and is reusable well beyond
deobfuscation (const-eval, IL analysis, teaching).

Two layers share one [`Value`] model:

- **`emul`** — an *abstract* emulator over a model stack. One straight-line pass: it folds
  arithmetic, bitwise/shift/conversion ops, comparisons, arrays and managed pointers, and
  yields `Value::Unknown` for anything it can't resolve (a load, an unmodeled call). It never
  follows control flow.
- **`interp`** — a *bounded concrete* interpreter that **does** follow branches and loops
  (under a step budget, so it always terminates) and can execute in-module static/generic
  calls, static fields, `RuntimeHelpers.InitializeArray` (FieldRVA blobs), a modeled
  `MemoryStream`, and the pure `Encoding`/`Buffer` helpers.

This is a *static-analysis* evaluator, not a conformant CLR: no GC, threading, reflection or
exception semantics, and it models only the BCL surface analysis needs.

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

## Concrete interpretation — run a whole method

[`eval`] runs a side-effect-free method with concrete arguments and returns the value it
produces, following branches and loops. It returns `None` if the method isn't interpretable,
needs an argument that isn't known, or exceeds the step budget.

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

## Running a decoder with shared static state

[`eval_with_statics`] runs a method against a persistent static-field store, so a type's
`.cctor` can populate a buffer that a later call reads back. That is what cracks an
obfuscator's string decryption: run the cctor to fill the backing array, then interpret
`Decrypt(id)` — including its `InitializeArray`, `MemoryStream` and `Encoding.GetString`
calls — to recover each literal. See [`StaticStore`] and [`is_interpretable`].

## Layout

| module       | role                                                                  |
|--------------|-----------------------------------------------------------------------|
| `value`      | the [`Value`] model (scalars, arrays, element refs, streams, encodings) |
| `emul`       | the abstract per-instruction emulator                                 |
| `interp`     | the concrete, control-flow-following interpreter                      |
| `intrinsics` | the BCL methods modeled directly — the extension point for new support |
| `opcodes`    | opcode classification driving interpretability                        |

To teach the interpreter a new BCL method, add an intrinsic: a variant, a recognition arm
(keyed on `hao`'s well-known method catalog, never a name string), and its stack effect.
