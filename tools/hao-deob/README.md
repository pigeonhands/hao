# hao-deob

[![crates.io](https://img.shields.io/crates/v/hao-deob.svg)](https://crates.io/crates/hao-deob) [![docs.rs](https://img.shields.io/docsrs/hao-deob)](https://docs.rs/hao-deob) [![license](https://img.shields.io/crates/l/hao-deob.svg)](https://github.com/pigeonhands/hao)

A static .NET deobfuscator built on [`hao`](../../core/hao): read a `Module`, undo what a
protector did to it, and get back a cleaned `Module` to write out. It is a library and a
command-line tool.

Everything is static: the target process is never started and nothing of it is loaded into a
runtime. Where a value has to be computed (a decrypted string, a folded constant), the module's
own code is run in [`hao-vm`](../hao-vm)'s interpreter, in a strict purity mode and under step,
call-depth and allocation limits, so a hostile input can neither reach the machine nor hang the
run.

```rust,no_run
use hao::Module;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let module = Module::from_path("Protected.dll")?;
    let clean = hao_deob::deobfuscate(module)?;
    clean.write_to_path("Clean.dll")?;
    Ok(())
}
```

hao-deob is measured against the output of real protectors. The sibling obfuscator
[`hao-obf`](../hao-obf) is one more of them and an independent adversary: hao-deob recovers its
formats from the protected module (the VM bytecode model in `engine::vm`, say) and never relies
on hao-obf shaping its output to be reversible, so its round-trip tests are best-effort. hao-obf
is a dev-dependency only, used by tests to produce samples.

## Available deobfuscators

`deobfuscate` and `Pipeline::with_builtins()` run every deobfuscator below that detects the
module; `hao-deob --list` prints the same names. A deobfuscator is either a **strategy**, which
undoes the protection, or **identify-only**, which reports the protector and leaves the module
to the generic cleanup.

| Name | What it does | Detected by |
|------|--------------|-------------|
| `ConfuserEx` | generic engine | `ConfusedByAttribute` on the module or assembly |
| `hao-obf` | VM devirtualization, generic engine (trusting its static holder types), module-initializer guard removal, helper type removal | `ObfuscatedByHao` attribute (certain); by shape, whatever the names (heuristic): a loader stub, a VM interpreter, guards in the module initializer, or a helper type used as only generated code uses one |
| `Agile.NET` | generic engine | `SecureTeam.Attributes.ObfuscatedBy…` attribute |
| `Babel` | generic engine | `BabelAttribute` / `BabelObfuscatorAttribute` type |
| `vm-devirt` | VM devirtualization, for any module with a recognizable interpreter | the interpreter's structure, no names |
| `CodeVeil` | identify-only | injected `____KILL` type (heuristic) |
| `CryptoObfuscator` | identify-only | `…ProtectedWithCryptoObfuscator…` attribute |
| `Dotfuscator` | generic engine | `DotfuscatorAttribute` type |
| `Goliath.NET` | identify-only | `ObfuscatedByGoliath…` attribute |
| `Phoenix Protector` | generic engine | a type namespace of the form `?…?` (heuristic) |
| `SmartAssembly` | identify-only | `SmartAssembly.Attributes.PoweredBy…` attribute |
| `Spices.NET` | identify-only | `NineRays.…` attribute |
| `VirtualGuard` | identify-only | `crocodile` / `spider` resource (heuristic) |
| `Xenocode` | generic engine | `…ProcessedByXeno…` attribute |

The **generic engine** is the sequence every strategy shares, each step a no-op where its
target is absent:

| Step | What it undoes |
|------|----------------|
| `unpack` | a whole-assembly packer: recognizes the loader stub by its call sequence (`GetManifestResourceStream` → `DeflateStream` → `Assembly.Load` → `Invoke`), recovers the keystream from the loader's decrypt loop, decrypts and inflates the payload, and replaces the stub with the module inside. A stub whose key can't be read from the loop, or whose payload doesn't inflate, exceeds the inflate cap (512 MiB by default) or isn't a module, is left as it is and reported |
| `string-decrypt` | string and constant encryption: runs each type initializer once in CLR order, then replaces a decrypter call over literal arguments, or a read of a static nothing writes after initialization, with the value |
| `inline` | calls to static methods that are a function of their arguments alone, with constant arguments (numbers, strings, arrays of them) |
| `mba` | mixed boolean-arithmetic: normalizes 32-bit integer expressions to a linear combination and re-emits the shorter form |
| `unflatten` | switch-dispatcher control-flow flattening, with a constant or a keyed/chained state |
| `cflow` | branches and switches on values that are constant on every path, or whose lowest bit decides them whatever the value (`x \| 1`, `x * (x + 1) & 1`), and the dead blocks they leave |
| `cleanup` | constant folding, dead stores, push/pop pairs |
| `prune-locals` | locals nothing references, and `nop`s |
| `proxy-inline` | reference proxies: thin forwarders, delegate fields bound once in a type initializer, field accessors |
| `deadcode` | non-visible types nothing references any longer |

`vm-devirt` recognizes an interpreter by structure alone (a static class with an
`(int32, object[]) -> object` dispatch method and an initializer whose tables recover by shape),
recovers the bytecode, its encryption, the operand cipher and what each opcode means from the
interpreter's own code, and lifts each virtualized method back to CIL. An interpreter with a
handler it can't model is left alone as a whole; a single method that doesn't decode keeps its
stub and is reported.

`hao-obf` goes by shape as well, so a build whose injected types and members carry other names
is recognized and cleaned the same. A helper type is a static class that is nothing but string
decoders, a pool of data with its initializer, delegate fields its initializer fills, or
forwarders; it counts towards detection only when the rest of the module uses it the way
generated code does (decoders always called with a literal, a pool always read at a constant
index, delegate types nothing else names, one call site per forwarder). Two limits follow from
shape alone:

- A build protected by nothing but opaque predicates over a key field, with the key's holder
  renamed, is not detected: the holder is, by shape, any static class with one integer field.
  Under its original name it is, as a hint. Protections that only rewrite code in place
  (arithmetic, MBA, flattening, opaque predicates) leave no type behind; the generic steps undo
  them whether or not `hao-obf` is detected.
- Once the engine has run, a helper-shaped static class that the module's code used before and
  that nothing references any more is dropped, public or not. In a library, a public static
  class of the application's own with a helper's shape goes the same way when every use of it
  inside the module was folded away; one the module never used is kept, as is the type of the
  entry point.

Protectors that need recognition beyond a metadata fingerprint are not handled yet: CodeFort,
CodeWall, DeepSea, .NET Reactor, Eazfuscator.NET, ILProtector, Mason Protector, MaxtoCode,
MPRESS, Obfuscar, Rummage, Skater.NET, DoubleZero. Nor are ConfuserEx's predicate-keyed
flattening, resource encryption and LZMA module packing.

Every rewrite is meant to keep what the program does: a call or a static read is replaced only
when nothing else is lost with it, a type is removed only when nothing can reach it, and
anything the engine can't prove is left in place. The `tests/semantics_*.rs` suites build
programs in code, deobfuscate them and compare what they print under `dotnet` before and after.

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

### Choosing which deobfuscators run

`deobfuscate` is shorthand for a `Pipeline` with all the built-ins. Build one yourself to pick
the deobfuscators you want. Each runs only if it detects the module; the generic cleanup of
every method runs each round unless `cleanup(false)` turns it off.

```rust,no_run
use hao::Module;
use hao_deob::{ConfuserEx, Pipeline};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let module = Module::from_path("Protected.dll")?;
    let clean = Pipeline::new()   // start empty; `with_builtins()` starts with all of them
        .with(ConfuserEx)
        .run(module)?;
    clean.write_to_path("Clean.dll")?;
    Ok(())
}
```

When a protector's marker has been stripped but you know what produced the sample, add its
deobfuscator with `force` to run it regardless of detection. A forced deobfuscator still only
changes what it recognizes, so forcing the wrong one normally does nothing.

```rust,no_run
use hao::Module;
use hao_deob::{ConfuserEx, Pipeline};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let module = Module::from_path("Stripped.dll")?;
    let clean = Pipeline::new().force(ConfuserEx).run(module)?;
    clean.write_to_path("Clean.dll")?;
    Ok(())
}
```

### Seeing what a run did

`Pipeline::detect` lists the deobfuscators that recognize a module without changing it.
`run_with` reports each event of a run to a `Progress` sink (a closure will do), and
`run_reporting` also returns a report, and the module even when a deobfuscator failed:

```rust,no_run
use hao::Module;
use hao_deob::{Pipeline, ProgressEvent};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let module = Module::from_path("Protected.dll")?;
    let mut pipeline = Pipeline::with_builtins()
        .max_rounds(4)                 // default 8
        .max_inflated_bytes(64 << 20)  // cap for unpacking, default 512 MiB
        .keep_debug_info(true);        // re-pin sequence points of rewritten methods

    for detection in pipeline.detect(&module) {
        println!("{} ({:?})", detection.name, detection.confidence);
    }

    let outcome = pipeline.run_reporting(module, &mut |event: &ProgressEvent| {
        if let ProgressEvent::StringsDecrypted { count } = event {
            println!("decrypted {count} constants");
        }
    });
    println!("{} rounds, ran {:?}", outcome.report.rounds, outcome.report.ran);
    if let Some(error) = &outcome.error {
        println!("stopped early: {error}");
    }
    outcome.module.write_to_path("Clean.dll")?;
    Ok(())
}
```

A round runs every deobfuscator that detects the module, then the cleanup. Rounds repeat until
one changes nothing, so what one deobfuscator exposes the others get to work on: a deobfuscator
runs again in the next round unless it left the module alone and nothing has changed it since.
`Pipeline::max_rounds` caps the rounds and `Deobfuscator::max_runs` one deobfuscator, so a
hostile or oscillating input can't loop forever; a run that stops at the cap says so
(`PipelineReport::hit_round_limit`, and a `round-limit` event).

### Recovering original names

If you kept the symbols map written when an assembly was renamed (one `original<TAB>generated`
pair per line), `SymbolRename` puts the original type, method and field names back:

```rust,no_run
use hao::Module;
use hao_deob::{Pipeline, SymbolMap, SymbolRename};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let map = SymbolMap::parse(&std::fs::read_to_string("symbols.map")?);
    let module = Module::from_path("Obfuscated.dll")?;
    let clean = Pipeline::with_builtins().with(SymbolRename::new(map)).run(module)?;
    clean.write_to_path("Clean.dll")?;
    Ok(())
}
```

### Adding your own deobfuscator

Everything that undoes something is a `Deobfuscator`: there is no separate pass concept. The
trait has a `name`, a `detect` returning how sure it is (`NotDetected` / `Heuristic` /
`Certain`), and two work hooks, of which you implement whichever fits, or both:

- `deobfuscate(&mut self, &mut Module, &mut dyn Progress) -> Result<bool>` for work on the
  whole module. It returns whether it changed anything, which is what asks for another round.
- `deobfuscate_block(&self, &mut Blocks) -> bool` for work on one method's block graph. The
  engine builds the graph, runs the hook to a fixpoint with the others and writes the body back
  only if something changed.

`use hao_deob::prelude::*;` brings in the trait and the engine pieces a strategy drives.

```rust,no_run
use hao_deob::prelude::*;

struct MyProtector;

impl Deobfuscator for MyProtector {
    fn name(&self) -> &str {
        "MyProtector"
    }

    fn detect(&self, module: &Module) -> Detection {
        if hao_deob::detect::has_type_named(module, "MyProtectorAttribute") {
            Detection::Certain
        } else {
            Detection::NotDetected
        }
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        // The steps every strategy shares, to a fixpoint.
        let changed = generic_engine().deobfuscate(module, progress)?;
        // Events outside the built-in set go out as `Custom`: a kind to match
        // on, a description, a value.
        progress.event(&ProgressEvent::custom("keys-recovered", "decryption keys recovered", 3));
        Ok(changed)
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let module = Module::from_path("Protected.dll")?;
    let clean = Pipeline::with_builtins().with(MyProtector).run(module)?;
    clean.write_to_path("Clean.dll")?;
    Ok(())
}
```

For a protector that only needs identifying, `MarkerProtector::new("Acme",
&["Acme.ProtectedByAcmeAttribute"])` is a ready-made recognizer over marker type names.

Deobfuscators compose with `Group`, itself a `Deobfuscator`, so groups nest. A group holds an
ordered list of members, one per name (a second member of a name is left out and reported as a
`duplicate-member` event). Each round it runs every member's module hook in order, then one
per-method block fixpoint over all members' block hooks: the hooks iterate together until none
changes anything, then those with `in_fixpoint() == false` (`prune-locals`) run once. Later
rounds skip a method that settled: a block hook declares what its result depends on
(`block_inputs()`: the blocks alone, the static methods they call as well, or anything in the
module) and runs again only once one of those changed. The default, `BlockInputs::Module`,
promises nothing, so a custom block hook sees every method in every round until you narrow it.

`generic_engine()` is such a group, of `generic_leaves()`. A pipeline hands its limits
(`RunOptions`) to `deobfuscate_with_options`, which a group passes on to its members; a
strategy that runs a group of its own should implement that hook and pass them on too, as the
built-in ones do.

The [`examples`](examples) directory has two programs to start from: `deobfuscate` (run the
built-ins and report) and `custom_deobfuscator` (a strategy with both hooks).

## Layout

- `src/engine/`: the protector-agnostic algorithms, none of which knows about a protector.
  The block graph (`blocks`) and the cross-block dataflow framework (`dataflow`) the rewrites
  share; control flow (`cflow`, `control_flow`); values (`inline`, `constants`, `simplify_expr`,
  `cleanup`, `faint`, `locals`); proxies (`proxies`); whole-module work (`compressor`, `vm`,
  `deadcode`, `guards`, `rename`, `debug_info`). The IL evaluator is `hao-vm`'s, re-exported as
  `engine::{emul, interp, value}`.
- `src/deobfuscators/`: the `Deobfuscator` trait and `RunOptions`; one leaf per engine
  algorithm (`generic`); the `Group` combinator, `generic_engine` and `simplify_methods`
  (`group`); the per-protector strategies and the recognizers (`protectors`).
- `src/pipeline.rs`: the `Pipeline`, its reports and progress events, `builtins` and
  `deobfuscate`.
- `src/detect.rs`: metadata fingerprint helpers for `detect` implementations.
- `src/main.rs`: the command-line tool.
