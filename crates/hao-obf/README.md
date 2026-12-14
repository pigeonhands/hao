# hao-obf

[![crates.io](https://img.shields.io/crates/v/hao-obf.svg)](https://crates.io/crates/hao-obf) [![docs.rs](https://img.shields.io/docsrs/hao-obf)](https://docs.rs/hao-obf) [![license](https://img.shields.io/crates/l/hao-obf.svg)](https://github.com/pigeonhands/hao)

Obfuscate .NET assemblies with [`hao`](../hao): common protection techniques implemented as pure
IL and metadata transforms. Load a module, apply protections, write it back — no GUI, no managed
C# runtime shim. Every helper a protection needs is emitted as IL (or calls the BCL) by hao
itself.

It is the counterpart of a hao-based deobfuscator: output is stamped with a marker attribute, so a
deobfuscator can detect and reverse it (the two validate each other round-trip).

## Protections

All are in [`hao_obf::protections`](https://docs.rs/hao-obf/latest/hao_obf/protections/index.html);
each has a `::new()` / `::default()`. `Obfuscator::all()` enables the always-on
set; the opt-in protections (Resources, Anti-tamper, Integrity) run only when
added explicitly (they rely on `Obfuscator::write` applying their writer hooks).

| Protection | Struct (under `hao_obf::`) | What it does |
| --- | --- | --- |
| Constants | `protections::constants::Constants` | Encrypts string and full-width numeric literals (`ldstr`, `ldc.i4/i8/r4/r8`) and array-initializer blobs (`InitializeArray`), decoded at runtime by injected methods. Configurable per kind (`strings`/`numbers`/`arrays`); `storage` selects the per-literal `ldstr` shape or a `FieldRVA byte[]` buffer (`InitializeArray`-filled) that leaves no literal blobs at the call sites. |
| Reference proxy | `protections::reference_proxy::ReferenceProxy` | Redirects `call`/`callvirt` (static, and intra-module instance/virtual on reference types) and `newobj` of intra-module reference-type constructors through generated static forwarder methods, hiding the target at the call site. (Generic-instance `MethodSpec` and `constrained.`/value-type targets are left unchanged.) |
| Rename | `protections::rename::Rename` | Renames types, methods, fields and (optionally) parameters (references fixed up via shared handles + member-ref fixup for generics); vtable-aware for interface-free `NewSlot` virtual groups; `Short`/`Sequential`/`Confusable` (Unicode homoglyph) modes, optional token-equal name `reuse` across types; `symbols.map` via the report. |
| Anti-debug | `protections::anti_debug::AntiDebug` | Injects a `<Module>` static constructor that exits if a managed debugger is attached (BCL-only, no P/Invoke). |
| Control flow | `protections::controlflow::ControlFlow` | `Switch` mode flattens a method into a `switch` dispatcher with an opaque-predicate key (stack-empty boundaries only); `Jump` mode shuffles basic blocks and reconnects them with branches (applies more broadly). |
| TypeScramble | `protections::typescramble::TypeScramble` | Rewrites a static method's class-typed parameters/return into method generic parameters, re-supplying the original types at each call site (signature-opaquing, runs on CoreCLR). |
| Resources (opt-in) | `protections::resources::Resources` | Encrypts embedded manifest resources and wraps `GetManifestResourceStream(string)` calls to decrypt on read. Not in `all()` (apps reading via `ResourceManager` aren't covered). |
| Anti-ILDasm | `protections::anti_ildasm::AntiIlDasm` | Stamps `SuppressIldasmAttribute` so `ildasm` refuses to disassemble (pure metadata, execution-neutral). |
| Anti-tamper (opt-in) | `protections::anti_tamper::AntiTamper` | Appends an FNV-1a-64 hash in a self-describing frame trailer (via a writer hook) and injects a `HaoAntiTamper` `<Module>` check that re-hashes the on-disk image and exits on mismatch. Requires `Obfuscator::write`. |
| Integrity (opt-in) | `protections::integrity::Integrity` | Signs the image with an ephemeral RSA-2048 key (SHA-256 / PKCS#1 v1.5), appends the signature in a frame trailer (writer hook), and injects a `HaoIntegrity` RSA verify against the embedded public key: fail-closed, and unforgeable without the discarded private key. Behind the default-on `integrity` feature; requires `Obfuscator::write`. |

Anti-tamper and integrity use *self-describing frame trailers* ([`len`][`magic`] framing) and distinct injected types, so enabling both composes: each verify walks the frames from the end of the file and peels any that aren't its own.

The marker attribute `ObfuscatedByHaoAttribute` is always stamped (not a selectable protection).

`obfuscate_with` returns a `Report` whose `symbols_map()` gives the `old\tnew` name map (a `symbols.map`) for the rename pass.

**Planned / out of scope:** control-flow exception-handler support, broader
vtable-aware rename, anti-dump and invalid-metadata (on the roadmap); x86/native
modes and the whole-assembly packer (out of scope).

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

## Command line

The crate is also a binary. With no `--only`, it runs the default set
(`Obfuscator::all`); the opt-in protections (`resources`, `anti-tamper`,
`integrity`) are run
only when named. Output goes through `Obfuscator::write`, so write-side
protections (anti-tamper's trailer) are applied.

```sh
cargo run -p hao-obf -- input.dll -o protected.dll          # default protections
cargo run -p hao-obf -- input.dll --only rename,control-flow --cf-mode jump
cargo run -p hao-obf -- input.dll --without typescramble --rename-public
cargo run -p hao-obf -- input.dll --only anti-tamper --symbols names.map -v
```

Options: `-o/--output`, `--seed <n>`, `--only <list>`, `--without <list>`,
`--rename-public`, `--cf-mode switch|jump`, `--symbols <path>`, `-v/--verbose`,
`-h/--help`. Protection names: `constants`, `reference-proxy`, `rename`,
`anti-debug`, `control-flow`, `typescramble`, `resources`, `anti-tamper`,
`integrity`,
`anti-ildasm`.

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao-obf/latest/hao_obf/). Start with
[`Obfuscator`](https://docs.rs/hao-obf/latest/hao_obf/struct.Obfuscator.html), then
[`protections`](https://docs.rs/hao-obf/latest/hao_obf/protections/index.html) and
[`pipeline`](https://docs.rs/hao-obf/latest/hao_obf/pipeline/index.html).

The `integrity` feature (on by default) enables the Integrity protection; it
pulls in `rsa`/`sha2`/`rand` for build-time signing (the runtime check is
BCL-only). Disable it with `--no-default-features` for a dependency-light build.

The `reflect` feature adds facet reflection roots, as in [hao](../hao#reflection).
