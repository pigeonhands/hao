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
`passes::vm_isa`) rather than importing them, and never relies on hao-obf shaping its output to
be reversible. Consequently the hao-obf round-trip tests are **best-effort** — hao-deob wins
where its analysis is strong enough and is allowed to lose where a strengthened protection
defeats it. hao-deob takes no non-dev dependency on hao-obf.

**Work in progress.** What's here so far:

- [x] `blocks`: a mutable basic-block CFG over a `hao` method body that round-trips to IL, with
      branch targets and exception-handler ranges recomputed from block edges (so passes can
      merge/move/delete blocks without touching raw instruction indices)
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
      into a block. The lattice is the documented extension point for a future masked/symbolic
      domain (only its `merge` and the emulator change; the worklist stays as-is)
- [x] control-flow simplification (`cflow`): resolve statically-known branches/switches —
      including two-operand comparison branches (`beq`/`bne.un`/`bge`/`bgt`/`ble`/`blt` and their
      unsigned forms) — and remove dead blocks, to a fixpoint; plus a **cross-block** constant-branch
      fold (`fold_constant_branches`) that uses the `dataflow` analysis to resolve a branch whose
      condition is constant on every path into its block (invisible to the per-block pass, which
      starts each block from unknown locals)
- [x] switch-dispatcher unflattening (`passes::control_flow`): the plain/masked-constant form
      (ConfuserEx, hao-obf `Switch`) and the keyed/chained form (hao-obf's default `KeyedSwitch`,
      `state ^= enc(from) ^ enc(to)`), recovered by forward state-propagation of the dispatch
      register (one emulator is reused and reset across a method's dispatchers, not reallocated
      per block/edge)
- [x] the configurable `Pipeline` of `Deobfuscator`s (detect → per-method passes → cleanup)
- [x] pure-call inlining (`inline`) and peephole cleanup (`cleanup`: constant folding, dead
      stores, push/pop)
- [x] generic arithmetic/MBA simplifier (`simplify_expr`): a symbolic normalizer, not a fixed
      reverse-codebook. Lifts each straight-line 32-bit integer expression to a canonical linear
      combination `c + Σ kᵢ·atomᵢ` (`~x ≡ -x-1`, `-(−x) ≡ x`, like terms collected), applies the
      two-variable MBA identities structurally — `(a^b)+2(a&b)→a+b`, `(a&b)+(a^b)→a|b`,
      `(a|b)−(a^b)→a&b`, `(a|b)−(a&b)→a^b` — regardless of operand order or nesting, and re-emits
      minimal IL. Every rewrite is a mod-2³² identity, sound on any matching code (no obfuscator
      cooperation assumed)
- [x] local/`nop` pruning (`locals`): after the fixpoint, drop locals nothing references any
      more (renumbering the survivors) and remove residual `nop`s — pinned (`fixed`) locals kept
- [x] proxy-call restoration (`passes::proxies`): static and non-virtual instance thin
      forwarders, and static-delegate (`ldsfld F; … ; callvirt Invoke`) dispatch bound once in a
      `.cctor`, rewritten back to direct calls — including delegate-based reference proxies, where
      the call site is folded through the forwarder and its hidden delegate all the way to the
      real target
- [x] reachability-based dead-type removal (`passes::deadcode`): drops non-visible helper types
      left unreferenced after inlining; never touches visible/referenced types
- [x] whole-assembly unpacking (`passes::compressor`), best-effort: recognizes a compressor/packer
      loader stub by its call sequence (`GetManifestResourceStream("payload")` → `DeflateStream`
      decompress → `Assembly.Load` → invoke) and, when the LCG `key` is a readable literal in the
      loader's decrypt loop, XOR-**decrypts** the payload, raw-INFLATEs it and replaces the stub
      with the recovered inner module. hao-obf now emits the key as a value-preserving arithmetic
      chain rather than a plaintext `ldc.i4`, so static recovery no longer reads it and the stub is
      left intact — the obfuscator and deobfuscator are independent adversaries, and the obf is not
      shaped to be unpackable
- [x] VM devirtualization (`passes::vm`): the inverse of hao-obf's opt-in VM protection —
      recognize the injected `HaoVm` interpreter by its stable surface (a static `HaoVm` with a
      `Run` method and a table-building `.cctor`), statically read the `.cctor` to recover the
      bytecode blob + LCG key, the opcode-tag permutation (`OpMap`), the per-method entry offsets,
      and the method/field/string tables, then decrypt and decode each method with hao-deob's
      **own** reverse-engineered decoder (`passes::vm_isa`, no hao-obf dependency) and lift every
      `VmInstr` back to CIL onto its stub — so the `HaoVm` type falls dead and is removed. Covers the integer core — 32- and 64-bit (`ldc.i8`, `conv.*`,
      long arithmetic) — calls, `ldstr` and field access (`ldfld`/`ldsfld`/`stsfld`); each
      recovered local's width (`int32`/`int64`) is inferred by abstract interpretation of the
      lifted stream
- [x] symbol recovery (`passes::rename`): restore original names from an hao-obf `symbols.map`
- [x] ConfuserEx: detection + switch control-flow unflattening (non-predicate mode)
- [ ] ConfuserEx: string + constant decryption, predicate/keyed flattening, resource decryption,
      LZMA module unpack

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
hao-deob <input> [-o <output>] [--only <name>]... [--symbols <path>] [--force]
hao-deob --list                 # list available deobfuscators
hao-deob --help
```

- `-o, --out <path>` — output file (default: `<input>.clean.<ext>`)
- `--only <name>` — run only the named deobfuscator(s) (repeatable, case-insensitive)
- `--symbols <path>` — restore original names from an hao-obf `symbols.map`
- `--force` — run the selected deobfuscators even if they don't detect the module (for
  samples whose marker was stripped)

```sh
hao-deob Protected.dll -o Clean.dll
hao-deob Stripped.exe --only ConfuserEx --force
hao-deob Obfuscated.dll --symbols symbols.map -o Clean.dll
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

#### Choosing which engine passes run

The generic per-method cleanup is an ordered, selectable set of `Pass`es — `inline`, `mba`,
`cflow`, `cleanup` (which iterate together to a fixpoint) then the finalizing `prune-locals`
(`engine_passes()` is the default set). Subset or extend it on the `Pipeline`:

```rust
use hao_deob::{engine_passes, Pipeline};
use hao_deob::engine::pass::Cleanup;

// Drop a pass by name, or run only an explicit subset.
let p = Pipeline::with_builtins().without_pass("mba");
let only_cleanup = Pipeline::new().only_passes(vec![Box::new(Cleanup)]);
assert_eq!(p.pass_names().filter(|n| *n == "mba").count(), 0);
let _ = (p, only_cleanup, engine_passes());
```

Passes whose `in_fixpoint()` is set iterate together (so subsetting never costs the
inline↔mba↔cflow↔cleanup interplay); the rest run once after it settles. `with_pass` appends your
own `Pass`. The protector-internal cleanup always uses the full default set; selection customizes
the *pipeline-level* generic cleanup.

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

    fn deobfuscate(&self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        // undo the protection on `module` in place; the engine's control-flow
        // simplification, inlining and cleanup run automatically afterwards.
        // Return whether anything changed — the pipeline re-runs while any
        // deobfuscator reports change (bounded by `max_rounds`).
        let _ = (module, progress);
        Ok(false)
    }
}

let module = Module::from_path("Protected.dll")?;
let clean = Pipeline::with_builtins().with(MyProtector).run(module)?;
clean.write_to_path("Clean.dll")?;
```

The pipeline re-runs the whole detect→deobfuscate→cleanup sequence until a full round changes
nothing, so one deobfuscator's output can unlock another's. Each deobfuscator runs at most
`max_runs()` times (default `1`), and the whole loop is capped by `Pipeline::max_rounds` (default
8), so a hostile or oscillating input cannot make it loop forever.

## Layout

- `engine/` — the protector-agnostic machinery: `blocks` (basic-block CFG), `emul` (emulator),
  `dataflow` (cross-block worklist fixpoint + value lattice), `cflow` (control-flow
  simplification), `inline` (pure-call inlining), `simplify_expr` (symbolic arithmetic/MBA
  normalizer), `cleanup` (peephole), `pass` (the selectable `Pass` set), and
  the module-wide `passes` (`compressor` whole-assembly unpacking, `vm` VM devirtualization,
  `constants` decryption, `control_flow` unflattening, `proxies` forwarder/delegate restoration,
  `deadcode` dead-type removal, `rename` symbol recovery).
- `protectors/` — one `Deobfuscator` per obfuscator (`protectors::confuserex::ConfuserEx`).
- `pipeline` — the `Pipeline`, the `Deobfuscator` trait, and the `Detection` outcome.
