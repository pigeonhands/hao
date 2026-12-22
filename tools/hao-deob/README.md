# hao-deob

[![crates.io](https://img.shields.io/crates/v/hao-deob.svg)](https://crates.io/crates/hao-deob) [![docs.rs](https://img.shields.io/docsrs/hao-deob)](https://docs.rs/hao-deob) [![license](https://img.shields.io/crates/l/hao-deob.svg)](https://github.com/pigeonhands/hao)

A static .NET deobfuscator built on [`hao`](../hao): read a `Module`, apply the right
obfuscator's passes, and get back a cleaned `Module` to write out. Everything is static —
abstract interpretation plus algorithm reimplementation — so it never executes the target and
has no runtime dependency. First target: **ConfuserEx**.

**Benchmark: real-world obfuscator output.** hao-deob is measured against assemblies produced
by the real tools — the ConfuserEx, Babel and Agile.NET corpora are its primary yardstick, not
any single cooperating producer. The sibling obfuscator [`hao-obf`](../hao-obf) is an
*independent adversary*: hao-deob reverse-engineers its formats (e.g. the VM bytecode in
`engine::vm::isa`) rather than importing them, and never relies on hao-obf shaping its output to
be reversible. Consequently the hao-obf round-trip tests are **best-effort** — hao-deob wins
where its analysis is strong enough and is allowed to lose where a strengthened protection
defeats it. hao-deob takes no non-dev dependency on hao-obf.

**Work in progress.** What's here so far:

- [x] `blocks`: hao's `BlockGraph` (a mutable basic-block CFG that round-trips to IL, with
      branch targets and exception-handler ranges recomputed from block edges, so passes can
      merge/move/delete blocks without touching raw instruction indices) plus the method context
      the passes read: argument types and the fixpoints that hit their round limit
- [x] abstract-interpretation IL emulator (`emul`): folds arithmetic/bitwise/conversions and
      arrays over a model stack; loads and calls yield `Unknown` (per-bit valid masks still to come)
- [x] bounded concrete interpreter (`interp`): executes a side-effect-free method (branches,
      loops, local arrays) with concrete arguments, under `hao-vm`'s `VmLimits` — a *cumulative*
      step budget (across nested calls), a call-depth cap and a `newarr` size cap — so a crafted
      hostile binary can't hang or OOM the deobfuscator. (Environment values such as
      `Environment.ProcessorCount` are left as `Unknown`, not folded: baking a host-specific value
      into the cleaned binary would not be semantics-preserving.)
- [x] cross-block dataflow framework (`dataflow`): a worklist fixpoint over the block graph that
      threads an abstract state (model stack + slot→value maps for args/locals) across edges,
      reusing the `emul` emulator as the per-block transfer function. A sound value lattice over
      `Value` joins at merge points — equal constants survive, anything differing (or `⊔ Unknown`)
      collapses to `Unknown` — so a value is recovered only when provably constant on *all* paths
      into a block. Exception handlers start from unknown locals (the runtime enters them from
      anywhere in their `try`), a `leave` target sees unknown locals (a `finally` may have run),
      and references to arrays/objects never cross a block boundary (the emulator mutates them in
      place, so one path's stores would leak into another's state). The lattice is the documented
      extension point for a future masked/symbolic domain (only its `merge` and the emulator
      change; the worklist stays as-is)
- [x] control-flow simplification (`cflow`): resolve statically-known branches/switches —
      including two-operand comparison branches (`beq`/`bne.un`/`bge`/`bgt`/`ble`/`blt` and their
      unsigned forms) — and remove dead blocks, to a fixpoint; plus a **cross-block** constant-branch
      fold (`fold_constant_branches`) that uses the `dataflow` analysis to resolve a branch whose
      condition is constant on every path into its block (invisible to the per-block pass, which
      starts each block from unknown locals)
- [x] switch-dispatcher unflattening (`engine::control_flow`): the plain/masked-constant form
      (ConfuserEx, hao-obf `Switch`) and the keyed/chained form (hao-obf's default `KeyedSwitch`,
      `state ^= enc(from) ^ enc(to)`), recovered by forward state-propagation of the dispatch
      register (one emulator is reused and reset across a method's dispatchers, not reallocated
      per block/edge)
- [x] the configurable `Pipeline` of `Deobfuscator`s (detect → per-method passes → cleanup)
- [x] pure-call inlining (`inline`) and peephole cleanup (`cleanup`: constant folding, dead
      stores, push/pop). Inlining and string decryption run the callee in `hao-vm`'s strict
      purity mode: a call whose run prints, reads the environment, or reaches an unmodeled BCL
      call or P/Invoke is left in place
- [x] static folding (`engine::constants`): every `.cctor` runs once, in CLR order (a type is
      initialized on first use, so a dependency's `.cctor` runs first and is not rerun), in
      strict purity mode. A static is folded only when its initializer completed, nothing writes
      it at runtime, and no other assembly can assign it (public statics of visible types are left
      alone, except on a recognised protector's own injected types); a static array is folded
      only when its reference is used for nothing but element reads and `ldlen`
- [x] faint-local elimination (`engine::faint`): removes a local whose value is never observed —
      a control-flow-flattening **state register** left behind as a dead self-referential chain
      (`num ^= c; …`, read only to compute its own next value). A dependency-graph (not flow-
      sensitive liveness) analysis, so the cyclic loop case is caught too; sound (only stores to a
      provably-unobserved local are dropped)
- [x] generic arithmetic/MBA simplifier (`simplify_expr`): a symbolic normalizer, not a fixed
      reverse-codebook. Lifts each straight-line 32-bit integer expression to a canonical linear
      combination `c + Σ kᵢ·atomᵢ` (`~x ≡ -x-1`, `-(−x) ≡ x`, like terms collected), applies the
      two-variable MBA identities structurally — `(a^b)+2(a&b)→a+b`, `(a&b)+(a^b)→a|b`,
      `(a|b)−(a^b)→a&b`, `(a|b)−(a&b)→a^b` — regardless of operand order or nesting, and re-emits
      minimal IL. Every rewrite is a mod-2³² identity, sound on any matching code (no obfuscator
      cooperation assumed); only `int32`-like arguments and locals are lifted (types come from the
      method signature the engine records on `Blocks::argument_types`), so `long`, native-int and float
      arithmetic is never rewritten
- [x] local/`nop` pruning (`locals`): after the fixpoint, drop locals nothing references any
      more (renumbering the survivors) and remove residual `nop`s — pinned (`fixed`) locals kept
- [x] proxy restoration (`engine::proxies`): static and non-virtual instance thin forwarders,
      static-delegate (`ldsfld F; … ; callvirt Invoke`) dispatch bound once in a `.cctor`, and
      **field proxies** (a static `get_N`/`set_N` whose body is one field access —
      `ldsfld`/`stsfld`/`ldfld`/`stfld`), all rewritten back to the direct call or field
      instruction — including delegate-based reference proxies, where the call site is folded
      through the forwarder and its hidden delegate all the way to the real target. A field proxy
      left dead on the user's own type (where no whole-type removal would reach it) is then dropped,
      unless another assembly could call it (public API is kept). A call site is redirected only
      when its type may access the target (no `MethodAccessException` for a private target), a
      `callvirt` site keeps its null check, and a delegate field whose address is taken
      (`ldsflda`) is never treated as a constant dispatcher
- [x] reachability-based dead-type removal (`engine::deadcode`): drops non-visible helper types
      left unreferenced after inlining; never touches visible/referenced types. References
      include attribute arguments (`typeof`, enum types), generic constraints, properties, events,
      catch types and parameter/return/generic-parameter attributes; an assembly with
      `[InternalsVisibleTo]` friends is left alone
- [x] whole-assembly unpacking (`engine::compressor`), best-effort: recognizes a compressor/packer
      loader stub by its call sequence (`GetManifestResourceStream("payload")` → `DeflateStream`
      decompress → `Assembly.Load` → invoke) and, when the LCG `key` is a readable literal in the
      loader's decrypt loop, XOR-**decrypts** the payload, raw-INFLATEs it and replaces the stub
      with the recovered inner module (refusing a payload that inflates past
      `DEFAULT_MAX_INFLATED_BYTES`, 512 MiB; `unpack_with_limit` takes another cap). hao-obf now emits the key as a value-preserving arithmetic
      chain rather than a plaintext `ldc.i4`, so static recovery no longer reads it and the stub is
      left intact — the obfuscator and deobfuscator are independent adversaries, and the obf is not
      shaped to be unpackable
- [x] VM devirtualization (`engine::vm`, driven by the producer-agnostic `vm-devirt` built-in):
      the inverse of hao-obf's opt-in VM protection — recognize the interpreter **structurally**,
      independent of any name: a static class with a `(int32, object[]) -> object` dispatch method
      and a `.cctor` whose static array fields recover into a complete table set *by shape* (the two
      `byte[]`s told apart by which one the `.cctor` decrypts in place). Because it keys on signature
      shape and unstrippable BCL element names (`MethodBase`/`FieldInfo`) rather than the
      `HaoVm`/`Code`/… names, it fires on a fully-renamed build — or another obfuscator's
      stack VM with the same bytecode format. It then statically reads the `.cctor` to recover the
      bytecode blob + LCG keystream (`engine::vm::model::recover_lcg` — seed *and* recurrence), the
      opcode-tag permutation (`OpMap`), the per-method entry offsets, and the method/field/string
      tables (from element stores or from `FieldRVA` initial data), recovers the **per-build operand cipher** — the three XOR keys (`u16`/`i32`/`i64`) that
      mask every slot index, immediate, branch target and `switch` count — from the `ldc` literals
      baked into the interpreter's own byte readers, and recovers **what each opcode means** by
      analysing the dispatch `switch` and handler bodies (`engine::vm::model`), along with the length
      of the frame header in front of each method's bytecode: the decoder is driven
      by the recovered semantics rather than a hardcoded opcode numbering, so a VM that orders or
      writes its handlers differently is decoded correctly where a fixed table would mis-decode it.
      It then decrypts and decodes each method with hao-deob's **own** reverse-engineered decoder
      (`engine::vm`, no hao-obf dependency) and lifts every `VmInstr` back to CIL onto its stub —
      then drops the now-dead interpreter type (by identity, so even a `public` one goes). Covers the
      integer core — 32- and 64-bit (`ldc.i8`, `conv.*`,
      long arithmetic) — floating point (`ldc.r4`/`ldc.r8`, `conv.r4`/`conv.r8`/`conv.r.un`), calls,
      `ldstr` and field access (`ldfld`/`stfld`/`ldsfld`/`stsfld`); each recovered local's width
      (`int32`/`int64`/`float32`/`float64`, or for a reference the type stored into it, `object`
      when paths disagree) is inferred by abstract interpretation of the lifted stream. A handler whose semantics can't be recovered leaves the whole VM virtualized rather
      than mis-lifting it; a single method whose bytecode doesn't decode or lift (an unmodeled
      opcode, an out-of-range operand or offset) keeps its stub and is reported as a
      `vm-method-skipped` progress event, while the other methods are still lifted (the interpreter
      then stays, since a stub still uses it)
- [x] symbol recovery (`engine::rename`): restore original names from an hao-obf `symbols.map`
- [x] ConfuserEx: detection + switch control-flow unflattening (non-predicate mode)
- [ ] ConfuserEx: string + constant decryption, predicate/keyed flattening, resource decryption,
      LZMA module unpack

## Available deobfuscators

Each protector has a `Deobfuscator` in a [`Pipeline`](#choosing-which-deobfuscators-run);
`deobfuscate` / `Pipeline::with_builtins` include all of them, and `hao-deob --list` prints the
names. Coverage comes in two levels: **full** (detection + protector-specific passes) and
**identify-only** (detection only — reported, then the generic engine cleanup runs; see
[`recognisers`](src/deobfuscators/protectors/recognisers.rs)).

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

Full strategies live under [`hao_deob::deobfuscators::protectors`](src/deobfuscators/protectors)
(one module each, like `confuserex`); see
[Adding your own deobfuscator](#adding-your-own-deobfuscator) to write one.

## Command line

`hao-deob` is both a library and a CLI:

```sh
hao-deob <input> [-o <output>] [--only <name>]... [--force <name>]...
         [--no-cleanup] [--max-rounds <n>] [--max-inflated-bytes <n>]
         [--keep-debug-info] [--symbols <path>] [--dry-run]
hao-deob --list                 # list the deobfuscators and engine steps
hao-deob --help
```

- `-o, --out <path>`: output file (default: `<input>.clean.<ext>`)
- `--only <name>`: run only the named deobfuscator or engine step instead of every
  deobfuscator (repeatable, case-insensitive). A deobfuscator still runs only when it detects the
  module; an engine step (`unpack`, `cflow`, `deadcode`, …) runs whatever the module is
- `--force <name>`: run the named deobfuscator even if it doesn't detect the module, for a
  sample whose marker was stripped (repeatable). The others still run on detection
- `--no-cleanup`: skip the generic cleanup of every method (see below)
- `--max-rounds <n>`: cap the detect, deobfuscate, cleanup rounds (default 8; a hostile module
  can keep changing)
- `--max-inflated-bytes <n>`: leave a packed module packed if its payload inflates past `<n>`
  bytes (default 512 MiB)
- `--keep-debug-info`: read `<input>.pdb`, keep the sequence points of the methods that
  change, and write a `.pdb` beside the output
- `--symbols <path>`: restore original names from a symbols map
- `--dry-run`: run everything and report it, without writing any file

```sh
hao-deob Protected.dll -o Clean.dll
hao-deob Stripped.exe --force ConfuserEx
hao-deob Flattened.dll --only unflatten --only cflow --no-cleanup
hao-deob Debug.dll --keep-debug-info -o Clean.dll
hao-deob Obfuscated.dll --symbols symbols.map -o Clean.dll
```

Each round runs the deobfuscators that detect the module, then the generic cleanup
(control-flow simplification, inlining, constant folding) of every method, protected or not.
`--no-cleanup` (or `Pipeline::cleanup(false)` in the library) turns the cleanup off, so only
what the selected deobfuscators touch changes. What ran is printed as it happens: detections,
unpacked layers, decrypted strings, devirtualized methods, and anything left alone with the
reason.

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

#### How the engine composes

There is no separate `Pass` concept: every undo step is a `Deobfuscator`, and one unit can do both
jobs from a single registration — a whole-module hook, `deobfuscate(&mut self, …)`, whose analysis
writes into the unit's *own* struct fields, and a per-method block hook, `deobfuscate_block(&self,
&mut Blocks)`, that reads them. The two hooks are sequential phases, so a block hook sees what the
module hook stashed with no interior mutability and no borrow juggling.

Composition is by one combinator, `Group` (itself a `Deobfuscator`, so groups nest). A `Group`
holds an ordered, name-deduped member list and **owns the shared fixpoint**. Each round it runs
(1) every member's module hook, in order, then (2) one shared per-method block fixpoint over all
members' block hooks — the block-scoped leaves (`inline`, `mba`, `unflatten`, `cflow`, `cleanup`)
iterate together until none changes anything, then the finalizing `prune-locals` runs once — and it
repeats the round to a fixpoint, so one member's work unlocks another's (unpacking exposes strings
to decrypt, decryption exposes branches to fold). Later rounds skip a method that settled: every
leaf declares what its block hook reads (`block_inputs()`: the blocks alone, the static methods they
call as well, or anything in the module), and the hook runs again only once one of those changed. The
default, `BlockInputs::Module`, promises nothing, so a custom block hook sees every method in every
round until you narrow it. A protector is just a `Group` of the generic
leaves it needs plus a `detect`.

The shared generic engine (unpack → decrypt → the block fixpoint → proxy-inline → dead types) is
what every built-in protector runs, and the `Pipeline` applies that block fixpoint
(`simplify_methods`) as a per-round cleanup so even an undetected module is tidied. VM
devirtualization is not part of this engine: the `vm-devirt` built-in recognizes a VM interpreter
structurally and detects/cleans up on its own, so it runs stand-alone on any VM-shaped module (and
the hao-obf strategy runs it first, so the engine sees the real method bodies).

### Recovering original names

If you kept the `symbols.map` hao-obf emitted when it renamed an assembly, feed it to the
`SymbolRename` pass to put the original type/method/field names back (generated names are
module-wide unique, so the map inverts unambiguously):

```rust
use hao::Module;
use hao_deob::{Pipeline, SymbolMap, SymbolRename};

let map = SymbolMap::parse(&std::fs::read_to_string("symbols.map")?);
let module = Module::from_path("Obfuscated.dll")?;
let clean = Pipeline::with_builtins().with(SymbolRename::new(map)).run(module)?;
clean.write_to_path("Clean.dll")?;
```

### Adding your own deobfuscator

Implement `Deobfuscator` for your protector and `with` it onto a pipeline — on its own or
alongside the built-ins. `detect` returns a `Detection` (`NotDetected` / `Heuristic` / `Certain`)
rather than a bare bool, so a strategy can say *how* sure it is. A `Deobfuscator` has two work
hooks and you implement whichever fits (or both): `deobfuscate(&mut Module, …)` for a whole-module
rewrite (shown below), and `deobfuscate_block(&mut Blocks) -> bool` for a per-method block rewrite
the engine folds into its shared per-method fixpoint (so you never rebuild `Blocks` yourself).
`use hao_deob::prelude::*;` pulls in the trait, `Detection`, and the engine building blocks
(`Blocks`, `cflow`, `emul`, `inline`, `cleanup`) a strategy drives:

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

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        // undo the protection on `module` in place; the engine's control-flow
        // simplification, inlining and cleanup run automatically afterwards.
        // `&mut self` lets analysis here stash strongly-typed state in your struct
        // for a `deobfuscate_block(&self, …)` hook to read in the same run.
        // Return whether anything changed — the pipeline re-runs while any
        // deobfuscator reports change (bounded by `max_rounds`).
        let _ = module;
        // Report what happened. Events outside the built-in set go out as
        // `ProgressEvent::Custom`: a kind to match on, a description, a value.
        progress.event(&ProgressEvent::custom("keys-recovered", "decryption keys recovered", 3));
        Ok(false)
    }
}

let module = Module::from_path("Protected.dll")?;
let clean = Pipeline::with_builtins().with(MyProtector).run(module)?;
clean.write_to_path("Clean.dll")?;
```

A `Progress` sink passed to `Pipeline::run_with` sees every event in order: the built-in ones
(`Detected`, `StringsDecrypted`, …) and any `Custom { kind, description, value }`, where `value`
is a `ProgressEventValue` (`None`, `Bool`, `Int`, `Float` or `String`).

The pipeline re-runs the whole detect→deobfuscate→cleanup sequence until a full round changes
nothing, so one deobfuscator's output can unlock another's. Each deobfuscator runs at most
`max_runs()` times (default `1`), and the whole loop is capped by `Pipeline::max_rounds` (default
8), so a hostile or oscillating input cannot make it loop forever.

A real protector is usually a composite: a `Group` of the generic leaves it needs (unpacking,
string decryption, the block cleanup, …) plus its own `detect` and any bespoke leaves. Because
`Group` is itself a `Deobfuscator`, you compose protectors the same way you compose leaves — see
`deobfuscators::protectors::confuserex` for a worked example.

## Layout

- `engine/` — the protector-agnostic machinery: a library of mutually-recursive IL-rewriting
  algorithms over a shared `blocks` (basic-block CFG) / `dataflow` (cross-block worklist fixpoint +
  value lattice) substrate, plus the `emul` emulator. The algorithms: `cflow` (control-flow
  simplification), `control_flow` (switch-dispatcher unflattening), `inline` (pure-call inlining),
  `simplify_expr` (symbolic arithmetic/MBA normalizer), `cleanup` (peephole), `locals` (pruning),
  `constants` (decryption), `proxies` (forwarder/delegate restoration), `compressor` (whole-assembly
  unpacking), `vm` (VM devirtualization), `deadcode` (dead-type removal), `rename` (symbol recovery).
- `deobfuscators/` — the unified `Deobfuscator` model: one thin leaf per engine algorithm
  (`deobfuscators::generic`), the `Group` combinator and the `simplify_methods` block fixpoint
  (`deobfuscators::group`; the fixpoint itself is `simplify`), and the per-obfuscator composites (`deobfuscators::protectors`, e.g.
  `protectors::confuserex::ConfuserEx`).
- `pipeline` — the `Pipeline`, the `Detection` outcome, and the `deobfuscate` entry point; the
  `Deobfuscator` trait lives in `deobfuscators`.
