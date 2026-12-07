# hao-deob

[![crates.io](https://img.shields.io/crates/v/hao-deob.svg)](https://crates.io/crates/hao-deob) [![docs.rs](https://img.shields.io/docsrs/hao-deob)](https://docs.rs/hao-deob) [![license](https://img.shields.io/crates/l/hao-deob.svg)](https://github.com/pigeonhands/hao)

A static .NET deobfuscator built on [`hao`](../hao): read a `Module`, apply the right
obfuscator's passes, and get back a cleaned `Module` to write out. Everything is static —
abstract interpretation plus algorithm reimplementation — so it never executes the target and
has no runtime dependency. First target: **ConfuserEx**.

**Work in progress.** What's here so far:

- [x] `blocks`: a mutable basic-block CFG over a `hao` method body that round-trips to IL, with
      branch targets and exception-handler ranges recomputed from block edges (so passes can
      merge/move/delete blocks without touching raw instruction indices)
- [x] abstract-interpretation IL emulator (`emul`): folds arithmetic/bitwise/conversions and
      arrays over a model stack; loads and calls yield `Unknown` (per-bit valid masks still to come)
- [x] bounded concrete interpreter (`interp`): executes a side-effect-free method (branches,
      loops, local arrays) with concrete arguments, under a step budget
- [x] control-flow simplification (`cflow`): resolve statically-known branches/switches, remove
      dead blocks, to a fixpoint
- [x] the configurable `Pipeline` of `Deobfuscator`s (detect → per-method passes → cleanup)
- [x] pure-call inlining (`inline`) and peephole cleanup (`cleanup`: constant folding, dead
      stores, push/pop)
- [x] ConfuserEx: detection + switch control-flow unflattening (non-predicate mode)
- [ ] ConfuserEx: string + constant decryption, predicate/keyed flattening, proxy-call
      restoration, resource decryption, LZMA module unpack
- [ ] unused type/method removal (drop decrypters/helpers left dead after inlining)

## Available deobfuscators

Each protector has a `Deobfuscator` in a [`Pipeline`](#choosing-which-deobfuscators-run);
`deobfuscate` / `Pipeline::with_builtins` include all of them, and `hao-deob --list` prints the
names. Coverage comes in two levels: **full** (detection + protector-specific passes) and
**identify-only** (detection only — reported, then the generic engine cleanup runs; see
[`protectors::catalog`](src/protectors/catalog.rs)).

| Protector | Level | Detection tell |
|-----------|-------|----------------|
| ConfuserEx / ConfuserEx2 / forks (`ConfuserEx`) | full: switch-dispatcher control-flow unflattening (non-predicate) | `ConfusedByAttribute` marker |
| Agile.NET / CliSecure | identify-only | `SecureTeam.Attributes.ObfuscatedBy…` attribute |
| Babel | identify-only | `BabelAttribute` / `BabelObfuscatorAttribute` type |
| CodeVeil | identify-only (heuristic) | injected `____KILL` type |
| CryptoObfuscator | identify-only | `…ProtectedWithCryptoObfuscatorAttribute` |
| Dotfuscator | identify-only | `DotfuscatorAttribute` type |
| Goliath.NET | identify-only | `ObfuscatedByGoliath…` attribute |
| Phoenix Protector | identify-only (heuristic) | type namespace of the form `?…?` |
| SmartAssembly | identify-only | `SmartAssembly.Attributes.PoweredBy…` attribute |
| Spices.NET | identify-only | `NineRays.*` attribute |
| VirtualGuard | identify-only (heuristic) | `crocodile` / `spider` VM resource |
| Xenocode | identify-only | `…ProcessedByXenocode` attribute |

**Deep-detection roadmap** (need IL/heuristic recognition, not yet wired): CodeFort, CodeWall,
DeepSea, dotNET Reactor, Eazfuscator.NET, ILProtector, Mason Protector, MaxtoCode, MPRESS,
Obfuscar, RATMalware, Rummage, Skater.NET, DoubleZero.

Full strategies live under [`hao_deob::protectors`](src/protectors) (one module each, like
`confuserex`); see [Adding your own deobfuscator](#adding-your-own-deobfuscator) to write one.

## Command line

`hao-deob` is both a library and a CLI:

```sh
hao-deob <input> [-o <output>] [--only <name>]... [--force]
hao-deob --list                 # list available deobfuscators
hao-deob --help
```

- `-o, --out <path>` — output file (default: `<input>.clean.<ext>`)
- `--only <name>` — run only the named deobfuscator(s) (repeatable, case-insensitive)
- `--force` — run the selected deobfuscators even if they don't detect the module (for
  samples whose marker was stripped)

```sh
hao-deob Protected.dll -o Clean.dll
hao-deob Stripped.exe --only ConfuserEx --force
```

The engine cleanup (control-flow simplification, inlining, constant folding) always runs after
any matching deobfuscator.

## Usage (library)

Load a protected assembly, deobfuscate it with every built-in protector, and write it back:

```rust
use hao::Module;
use hao_deob::deobfuscate;

let module = Module::from_path("Protected.dll")?;
let clean = deobfuscate(module)?;
clean.write_to_path("Clean.dll")?;
```

### Choosing which deobfuscators run

`deobfuscate` is shorthand for a `Pipeline` with all the built-ins. Build one yourself to pick
exactly the deobfuscators you want (each only runs if it detects the module; the generic engine
cleanup always runs afterwards):

```rust
use hao::Module;
use hao_deob::{ConfuserEx, Pipeline};

let module = Module::from_path("Protected.dll")?;
let clean = Pipeline::new()   // start empty; `with_builtins()` starts with all of them
    .with(ConfuserEx)
    .run(module)?;
clean.write_to_path("Clean.dll")?;
```

#### Forcing a deobfuscator past detection

`with` only runs a deobfuscator if it `detect`s the module. When the protector's marker has been
stripped but you *know* what produced the sample, add it with `force` to run it regardless:

```rust
use hao::Module;
use hao_deob::{ConfuserEx, Pipeline};

let module = Module::from_path("StrippedButIKnowItsConfuserEx.dll")?;
let clean = Pipeline::new().force(ConfuserEx).run(module)?;
clean.write_to_path("Clean.dll")?;
```

A forced deobfuscator's passes still only change what they recognize, so forcing the wrong one is
normally a no-op rather than corruption.

### Adding your own deobfuscator

Implement `Deobfuscator` for your protector and `with` it onto a pipeline — on its own or
alongside the built-ins. `detect` returns a `Detection` (`NotDetected` / `Heuristic` / `Certain`)
rather than a bare bool, so a strategy can say *how* sure it is. `use hao_deob::prelude::*;`
pulls in the trait, `Detection`, and the engine passes (`Blocks`, `cflow`, `emul`, `inline`,
`cleanup`) a strategy drives:

```rust
use hao_deob::prelude::*;

struct MyProtector;

impl Deobfuscator for MyProtector {
    fn name(&self) -> &str {
        "MyProtector"
    }

    fn detect(&self, module: &Module) -> Detection {
        // recognize your protector's fingerprint (a marker attribute, a runtime
        // type, a resource, …)
        if module.assembly.is_some() {
            Detection::Certain
        } else {
            Detection::NotDetected
        }
    }

    fn deobfuscate(&self, module: &mut Module, progress: &mut dyn Progress) -> Result<()> {
        // undo the protection on `module` in place; the engine's control-flow
        // simplification, inlining and cleanup run automatically afterwards
        let _ = (module, progress);
        Ok(())
    }
}

let module = Module::from_path("Protected.dll")?;
let clean = Pipeline::with_builtins().with(MyProtector).run(module)?;
clean.write_to_path("Clean.dll")?;
```

## Layout

- `engine/` — the protector-agnostic machinery: `blocks` (basic-block CFG), `emul` (emulator),
  `cflow` (control-flow simplification), `inline` (pure-call inlining), `cleanup` (peephole).
- `protectors/` — one `Deobfuscator` per obfuscator (`protectors::confuserex::ConfuserEx`).
- `pipeline` — the `Pipeline`, the `Deobfuscator` trait, and the `Detection` outcome.
