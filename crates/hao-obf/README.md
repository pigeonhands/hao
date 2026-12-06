# hao-obf

[![crates.io](https://img.shields.io/crates/v/hao-obf.svg)](https://crates.io/crates/hao-obf) [![docs.rs](https://img.shields.io/docsrs/hao-obf)](https://docs.rs/hao-obf) [![license](https://img.shields.io/crates/l/hao-obf.svg)](https://github.com/pigeonhands/hao)

Obfuscate .NET assemblies with [`hao`](../hao): common protection techniques implemented as pure
IL and metadata transforms. Load a module, apply protections, write it back — no GUI, no managed
C# runtime shim. Every helper a protection needs is emitted as IL (or calls the BCL) by hao
itself.

It is the counterpart of a hao-based deobfuscator: output is stamped with a marker attribute, so a
deobfuscator can detect and reverse it (the two validate each other round-trip).

**Work in progress.** Implemented so far:

- [x] **Rename** — types, methods and fields, references fixed up via hao's shared handles;
      conservative policy (skips virtual/special/P-Invoke/public-by-default); `Short` and
      `Sequential` name modes. (Vtable-aware renaming of overrides and a `symbols.map` export
      are follow-ups.)
- [x] **Control flow** — switch-dispatcher flattening with an opaque-predicate key transform;
      only reroutes where the evaluation stack is empty (pure IL, semantics preserved).
      (Exception-handler regions and `switch` instructions are follow-ups.)
- [x] **Constants (string + number encryption)** — each `ldstr` and full-width numeric literal
      (`ldc.i4/i8/r4/r8`) becomes `ldstr <encoded>; call Decode…`, via injected xor decoders
      (strings through UTF-8, numbers through `BitConverter`). Configurable per kind. (Array
      initializers, a stronger keystream, and byte-level parity are follow-ups.)
- [x] **Anti-ILDasm** — stamps `SuppressIldasmAttribute` so `ildasm` refuses the assembly
      (pure metadata, execution-neutral)
- [x] **Reference proxy** (mild) — static `call`s are redirected through generated forwarder
      methods, so call sites no longer reference the target directly. (Instance/virtual calls,
      delegate/field proxies and token encoding are follow-ups.)
- [x] **Anti-debug** — injects a `<Module>` cctor that exits if a managed debugger is attached
      (`Debugger.IsAttached`), using BCL calls only (no P/Invoke)
- [ ] Resource encryption, number/array encryption, anti-tamper

```rust
use hao::prelude::*;
use hao_obf::Obfuscator;

let mut module = Module::from_path_no_resolve("input.dll")?;
Obfuscator::all().obfuscate(&mut module)?;   // every built-in protection
module.write_to_path("protected.dll")?;
```

## Choosing which protections to run

The pipeline is an ordered list of protections. `Obfuscator::all()` starts with every built-in
(constants → reference-proxy → rename → anti-debug → control-flow → anti-ILDasm); `Obfuscator::new()` starts empty. Add passes with
`add_protection` and drop them by type with `remove_protection::<T>()`.

```rust
use hao_obf::Obfuscator;
use hao_obf::protections::controlflow::ControlFlow;

// Every built-in except control-flow flattening, with a fixed seed.
let obfuscator = Obfuscator::all()
    .with_seed(0x1234)
    .remove_protection::<ControlFlow>();
```

Build an exact pipeline from scratch — order is the order you add — and configure a pass by
constructing it with the settings you want:

```rust
use hao_obf::Obfuscator;
use hao_obf::protections::constants::Constants;
use hao_obf::protections::rename::{NameMode, Rename};

let obfuscator = Obfuscator::new()
    .add_protection(Constants::new())
    .add_protection(Rename { mode: NameMode::Sequential, rename_public: true });
```

## Writing your own protection

A protection is any type that implements [`pipeline::Protection`]. Its `run` receives a
[`pipeline::Context`] with the `hao::Module` being obfuscated (`cx.module`) and the run's seeded
random generator (`cx.rng`). Register it with `add_protection`; it runs after the built-ins (or on
its own, if you disable them).

```rust
use hao::prelude::*;
use hao_obf::pipeline::{Context, Protection};
use hao_obf::{Obfuscator, Result};

/// Prepend a `nop` to every method body.
#[derive(Debug)]
struct Nopper;

impl Protection for Nopper {
    fn name(&self) -> &str {
        "nopper"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        for method in cx.module.all_methods() {
            let mut m = method.get_mut();
            if let Some(body) = m.body.as_mut() {
                if !body.instructions.is_empty() {
                    body.insert(0, [Instruction::simple(OpCode::Nop)]);
                }
            }
        }
        Ok(())
    }
}

let mut module = Module::from_path_no_resolve("input.dll")?;
Obfuscator::all()
    .add_protection(Nopper)          // appended after the built-ins
    .obfuscate(&mut module)?;

// ...or run only your own pass:
let only_mine = Obfuscator::new().add_protection(Nopper);
```

Draw any randomness from `cx.rng.stream("your-pass-name")` so your choices are reproducible and
independent of the other passes.

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao-obf/latest/hao_obf/). Start with
[`Obfuscator`](https://docs.rs/hao-obf/latest/hao_obf/struct.Obfuscator.html), then
[`protections`](https://docs.rs/hao-obf/latest/hao_obf/protections/index.html) and
[`pipeline`](https://docs.rs/hao-obf/latest/hao_obf/pipeline/index.html).

The `reflect` feature adds facet reflection roots, as in [hao](../hao#reflection).
