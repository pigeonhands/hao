# hao-obf

[![crates.io](https://img.shields.io/crates/v/hao-obf.svg)](https://crates.io/crates/hao-obf) [![docs.rs](https://img.shields.io/docsrs/hao-obf)](https://docs.rs/hao-obf) [![license](https://img.shields.io/crates/l/hao-obf.svg)](https://github.com/pigeonhands/hao)

Obfuscate .NET assemblies with [`hao`](../../core/hao): common protection techniques implemented as pure
IL and metadata transforms. Load a module, apply protections, write it back — no GUI, no managed
C# runtime shim. Every helper a protection needs is emitted as IL (or calls the BCL) by hao
itself.

hao-obf and a deobfuscator (including a hao-based one) are independent adversaries: each
protection is chosen for runtime correctness and resistance to analysis, never to be reversible.
Correctness is proven by *executing* the obfuscated assembly, not by round-tripping it through a
deobfuscator. Output carries no provenance marker by default; stamping one is opt-in (see below).

## Protections

All are in [`hao_obf::protections`](https://docs.rs/hao-obf/latest/hao_obf/protections/index.html);
each has a `::new()` / `::default()`. The **Default** column marks the ones
`Obfuscator::all()` enables, and the table is ordered by `all()`'s apply order;
the rest run only when added explicitly with `add_protection` /
`add_protection_for` (the writer-hook ones — Anti-tamper, Integrity — also need
`Obfuscator::write` to apply their hooks). Two explicit-use passes deliberately
stay out of `all()` because they duplicate a default's axis: `constant_pool`
overlaps `constants` and `opaque_field` overlaps `opaque`.

Default rows are listed in `all()`'s apply order; opt-in rows follow.

The **Feature** column names the cargo feature a protection needs (blank = no
feature gate; feature `(default)` is on unless you build with
`--no-default-features`).

| Protection | Default | Feature | Struct (under `hao_obf::`) | What it does |
| --- | --- | --- | --- | --- |
| Arithmetic | ✓ | — | `protections::arithmetic::Arithmetic` | Replaces each 32-bit integer literal with a randomized, value-preserving `add`/`sub`/`xor` chain (random op mix and depth per site, seeded by the build RNG), so no literal and no fixed shape survive. Runs first in `all()` so `constants` then re-encrypts the chain's own literals. The per-site chain-length ceiling is configurable via `Arithmetic::max_depth` (default 4). |
| Constants | ✓ | — | `protections::constants::Constants` | Encrypts string and full-width numeric literals (`ldstr`, `ldc.i4/i8/r4/r8`) and array-initializer blobs (`InitializeArray`), decoded at runtime by injected methods. Configurable per kind (`strings`/`numbers`/`arrays`); `storage` selects the per-literal `ldstr` shape or a `FieldRVA byte[]` buffer (`InitializeArray`-filled) that leaves no literal blobs at the call sites. `per_site_keys` (per-literal storage) gives each site its own key, passed inline as an extra `int` decoder argument, so a literal encodes differently per site and the decoder can't run on the ciphertext alone. |
| MBA | ✓ | — | `protections::mba::Mba` | Substitutes a primitive binary op (`add`/`sub`/`and`/`or`/`xor`) with one of several equivalent mixed boolean-arithmetic identities, chosen at random per site; the `int32` forms use a constant gate while the `int64`-safe forms are constant-free, so the rewrite is width-correct. |
| Interleaved MBA | ✓ | — | `protections::interleaved_mba::InterleavedMba` | Takes several independent arithmetic sites in one basic block, MBA-expands each (reusing `mba`'s identities), lowers every expansion to stack-neutral three-address steps parked in fresh temp locals, then emits those steps **interleaved** out of order — so no one expression's obfuscation reads as a contiguous run of IL — and collapses each original site to an `ldloc` of its result. Runs right after `mba`. Only touches sites whose operands are block-invariant (pure loads not overwritten in the block), and skips methods with exception handlers. |
| Reference proxy | ✓ | — | `protections::reference_proxy::ReferenceProxy` | Redirects `call`/`callvirt` (static, and intra-module instance/virtual on reference types) and `newobj` of intra-module reference-type constructors through generated static forwarder methods, hiding the target at the call site. `Mode::Delegate` (the default) additionally routes static targets through a generated delegate bound in a `.cctor` and invoked via `Invoke`, so no direct target token remains in the forwarder and the generic `ldarg…; call; ret` inliner doesn't match; instance targets fall back to a plain forwarder. `Mode::Forwarder` is the lighter, plain-forwarder-only option. (Generic-instance `MethodSpec` and `constrained.`/value-type targets are left unchanged.) |
| Field proxy | ✓ | — | `protections::field_proxy::FieldProxy` | Redirects intra-module `ldfld`/`stfld`/`ldsfld`/`stsfld` (on non-generic declaring types; instance accesses on reference types) through generated static `get_N`/`set_N` methods emitted into the field's own declaring type, so they keep its accessibility. |
| Rename | ✓ | — | `protections::rename::Rename` | Renames types, methods, fields and (optionally) parameters (references fixed up via shared handles + member-ref fixup for generics); vtable-aware for interface-free `NewSlot` virtual groups; `Short`/`Sequential`/`Confusable` (Unicode homoglyph) modes, optional token-equal name `reuse` across types; `symbols.map` via the report. |
| Anti-debug | ✓ | — | `protections::anti_debug::AntiDebug` | Injects a `<Module>` static constructor that exits if a managed debugger is attached (BCL-only, no P/Invoke). |
| Control flow | ✓ | — | `protections::controlflow::ControlFlow` | `KeyedSwitch` (default) flattens a method into a `switch` dispatcher whose state is chained per edge (`state ^= delta`) so the dispatch isn't readable from a single operand; `Switch` stores the next state as a plain (xor-masked) constant; both need stack-empty boundaries. For a method with exception handlers (which full flattening rejects) the switch modes instead flatten the straight-line **prefix** before the first protected region, copying the region and everything after it through verbatim (all handler kinds preserved). `Jump` shuffles basic blocks and reconnects them with branches (applies more broadly). |
| Opaque predicates | ✓ | — | `protections::opaque::OpaquePredicates` | Guards each method entry with an always-taken predicate and a dead junk block. The predicate is built on a **runtime** value — `Environment.ProcessorCount`, an un-evaluable BCL call — not a literal, so it can't be constant-folded (a tool that reasons about the lowest bit of the value can still decide the branch, as hao-deob does); the form is chosen per site from value-agnostic identities that hold for every 32-bit input (`x\|1` is odd → `brtrue`; `x*(x+1)` and `x*x+x` are even → `brfalse`). |
| TypeScramble | ✓ | — | `protections::typescramble::TypeScramble` | Rewrites a method's signature (and, at higher `Aggression`, body locals and whole type definitions) into generic parameters, re-supplying the original types at each call site (signature-opaquing, runs on CoreCLR). |
| Anti-ILDasm | ✓ | — | `protections::anti_ildasm::AntiIlDasm` | Stamps `SuppressIldasmAttribute` so `ildasm` refuses to disassemble (pure metadata, execution-neutral). |
| Constant pool | — | — | `protections::constant_pool::ConstantPool` | Moves integer literals into a shared `int[]` and replaces each load with a pool-index `ldelem`. Opt-in: overlaps `constants` on the literal axis, so it is not stacked on top of it by default. |
| Opaque field | — | — | `protections::opaque_field::OpaqueFieldPredicates` | A field-keyed opaque predicate whose guard field is seeded in a `.cctor` from a runtime BCL call (`Environment.ProcessorCount \| 1`), so it can't be folded to a constant; each guard is a cheap `ldsfld`. Opt-in: overlaps `opaque`. |
| Anti-dump | — | — | `protections::anti_dump::AntiDump` | Scrubs the assembly's in-memory PE headers at startup (zeroes the PE signature and the Cor20 metadata-directory entry) so a process dump can't be rebuilt into a valid .NET assembly, while the already-loaded CLR keeps running. Emits `kernel32` `GetModuleHandleW`/`VirtualProtect` P/Invokes; **Windows only** (a copy-on-write PE mapping is required — Linux maps the assembly read-only and file-backed, so the scrub both can't and needn't run), gated by an explicit `RuntimeInformation.IsOSPlatform` check that makes it a clean no-op elsewhere. |
| Resources | — | — | `protections::resources::Resources` | Encrypts embedded manifest resources and wraps `GetManifestResourceStream(string)` calls to decrypt on read. Not in `all()` (apps reading via `ResourceManager` aren't covered). |
| Anti-tamper | — | — | `protections::anti_tamper::AntiTamper` | Appends an FNV-1a-64 hash in a self-describing frame trailer (via a writer hook) and injects a `HaoAntiTamper` `<Module>` check that re-hashes the on-disk image and runs the tamper response on mismatch. The response is configurable via `AntiTamper::on_tamper` — `TamperAction::Exit(code)` (default `Exit(0)`) or `TamperAction::FailFast(message)` (an uncatchable abort). Requires `Obfuscator::write`. |
| Integrity | — | `integrity` (default) | `protections::integrity::Integrity` | Signs the image with an ephemeral RSA-3072 key (generated on first use; SHA-256 / PKCS#1 v1.5), appends the signature in a frame trailer (writer hook), and injects a `HaoIntegrity` RSA verify against the embedded public key: fail-closed, and unforgeable without the discarded private key. The tamper response is configurable via `Integrity::on_tamper` (see `TamperAction`). Behind the default-on `integrity` feature; requires `Obfuscator::write`. |
| VM (per-method) | — | — | `protections::vm::Vm` | Virtualizes eligible methods into custom bytecode run by an emitted interpreter. Modeled subset: the integer core, 32- *and* 64-bit (`ldc.i4`/`ldc.i8`, the integer conversions `conv.i4`/`conv.i8`/`conv.u1`/`conv.u2`/`conv.u4`/`conv.u8`), **floating point** (`ldc.r4`/`ldc.r8`, `conv.r4`/`conv.r8`/`conv.r.un`, float arithmetic and ordered/unordered compares), and arithmetic/bitwise/comparison/branch opcodes that dispatch on each boxed operand's run-time type (`int`/`long`/`float`/`double`); reflection-invoked method calls (`call`/`callvirt`/`newobj`), `ldstr`, and field access — instance (`ldfld`/`stfld`) and static (`ldsfld`/`stsfld`). In a virtualizable signature, params and the non-void return may be the int-family, `long`, `float`/`double`, or a reference type (`string`/`object`/a class), and instance methods with a reference `this` are allowed. Each build ships a shuffled opcode-tag alphabet, per-build-keyed operands, and an xor-encrypted bytecode blob (decrypted by the interpreter's `.cctor` at startup). Each call allocates its own locals and operand stack, sized by the frame header in front of the method's bytecode, so concurrent, recursive and exception-unwound calls can't disturb one another. Heavy; register via `add_protection_for` against a narrow `Scope`. `Vm::report_skipped(true)` reports how many target methods were left un-virtualized as ineligible. |
| Compressor | — | `compressor` (default) | `protections::compressor::Compressor` | Packs the whole (already-obfuscated) assembly: serializes the module, raw-DEFLATE compresses it (via `flate2`, matching .NET `DeflateStream`), **encrypts** the compressed bytes with an LCG XOR keystream seeded by a fresh per-build 32-bit key (the same keystream the VM protection uses for its bytecode, `interp_emit::encrypt_blob`), and embeds the result as a `payload` manifest resource inside a tiny **stub** whose `int Main` reads the resource into a `byte[]`, **decrypts it** with the key (reconstructed at runtime from a value-preserving arithmetic chain, not a plaintext `ldc.i4`), decompresses the blob, `Assembly.Load`s the inner image, invokes its original entry point and **propagates its exit code** (handling `Main()` vs `Main(string[])`; an inner `int Main`'s return becomes the stub's, else 0). The original types and metadata no longer sit in the shipped file. Runs last and rewrites the module into the stub, so it's opt-in and composes after the other passes. Behind the default-on `compressor` feature. A library (no entry point) is left untouched. Targets both **.NET (Core)** — `DeflateStream`/`CompressionMode` from the `System.IO.Compression` facade — and **.NET Framework**, where those types live in `System.dll` (v4.0.0.0, ECMA-key signed); the stub references the right assembly for the packed image's runtime. The stub keeps the original image **kind/subsystem** (a WinExe stays a GUI app, no console-window flash) and the original assembly **version/culture/flags/public key**, deep-imports the inner module's **assembly/module custom attributes** (e.g. `TargetFrameworkAttribute`) so they survive the pack, and is itself stamped **anti-ILDasm**. For a strong-named input the stub is **delay-signed** (slot + `STRONG_NAME_SIGNED` reserved for a later `sn -R`), or fully signed from a supplied SNK (`Obfuscator::with_signing_key`, the `signing` feature). **Incompatible with Integrity**: that pass's cctor hashes the running assembly's own file via `Assembly.Location`, which is empty for a memory-loaded inner module, so enabling both is rejected with a clear error rather than emitting a binary that throws at launch. The embedded `payload` resource is **encrypted** (see above), so it is not a standalone DEFLATE stream — inflating it directly fails until the loader's keystream decrypts it. |
| Body encryption | — | `body_encryption` | `protections::body_encryption::BodyEncryption` | Encrypts eligible method IL **bodies at rest**: each body's CIL is XOR-encrypted with the shared LCG keystream (`interp_emit::encrypt_blob`, the same one the VM/compressor use) and stored as a `byte[]` in an injected `HaoBodies` type; the shipped method keeps its name/signature but its body becomes a small reflection stub. An injected `<Module>` initializer (`HaoBodies.Build`, run at load before any body is JIT-compiled) decrypts each blob and rebuilds the real body as a `DynamicMethod` via `DynamicILInfo.SetCode` — a supported CoreCLR reflection API — so the plaintext IL never sits in the file. **Scope: .NET Core / CoreCLR only.** Rather than patch the JIT's in-memory view of a body (which depends on runtime internals and is fragile), v1 rebuilds via `DynamicMethod`, which constrains eligibility to the shape that rebuilds with **no metadata-token fixups**: `static int(int…)` methods whose body is **token-free** (pure integer arithmetic, locals, branches, `switch` — no `call`/`newobj`/`ldstr`/`ldsfld`/`ldtoken`/…), with only `int` locals and no exception handlers. Anything else is left untouched. Methods that call into the BCL are out of scope for v1; broader coverage (token remapping via `DynamicILInfo.GetTokenFor`) is future work. Behind the `body_encryption` feature (off by default); register via `add_protection`/`add_protection_for`. |

Anti-tamper and integrity use *self-describing frame trailers* (a length-prefixed, magic-tagged framing) and distinct injected types, so enabling both composes: each verify walks the frames from the end of the file and peels any that aren't its own.

The provenance marker attribute `ObfuscatedByHaoAttribute` is **off by default** and stamped only when you opt in with `Obfuscator::with_marker(true)` (it is not a selectable protection). A recognizable stamp that identifies hao-obf's output is itself an anti-obfuscation tell, so it is provenance you enable deliberately — e.g. to let a cooperating deobfuscator detect the output — not a default signal.

`obfuscate_with` returns a `Report` whose `symbols_map()` gives the `old\tnew` name map (a `symbols.map`) for the rename pass.

**Planned / out of scope:** fuller control-flow exception-handler support
(straight-line prefix flattening is done; per-region flattening of the protected
blocks themselves is deferred), broader vtable-aware rename, and further
metadata tricks (the shadow-heap and data-directory-shrink tricks are done — see
*Write-time options* — with heavier shapes still on the roadmap); x86/native
modes (out of scope).

```rust,no_run
use hao::prelude::*;
use hao_obf::Obfuscator;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut module = Module::from_path_no_resolve("input.dll")?;
    Obfuscator::all().obfuscate(&mut module)?;   // every built-in protection
    module.write_to_path("protected.dll")?;
    Ok(())
}
```

## Choosing which protections to run

The pipeline is an ordered list of protections. `Obfuscator::all()` enables a curated subset
(arithmetic → constants → MBA → interleaved-MBA → reference-proxy → field-proxy → rename → anti-debug → control-flow → opaque-predicates → typescramble → anti-ILDasm); `Obfuscator::new()` starts empty. Add passes with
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
    .add_protection(Rename { mode: NameMode::Sequential, rename_public: true, ..Default::default() });
```

## Writing your own protection

A protection is any type that implements [`pipeline::Protection`]. Its `run` receives a
[`pipeline::Context`] with the `hao::Module` being obfuscated (`cx.module`) and the run's seeded
random generator (`cx.rng`). Register it with `add_protection`; it runs after the built-ins (or on
its own, if you disable them).

```rust,no_run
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

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut module = Module::from_path_no_resolve("input.dll")?;
    Obfuscator::all()
        .add_protection(Nopper)          // appended after the built-ins
        .obfuscate(&mut module)?;

    // ...or run only your own pass:
    let only_mine = Obfuscator::new().add_protection(Nopper);
    only_mine.obfuscate(&mut module)?;
    Ok(())
}
```

Draw any randomness from `cx.rng.stream("your-pass-name")` so your choices are reproducible and
independent of the other passes.

## Write-time options

Some transforms apply when the output is written rather than during the pass
pipeline, so they are configured on the `Obfuscator` and take effect through
`Obfuscator::write` (all off/none by default):

```rust
use hao_obf::Obfuscator;

let obfuscator = Obfuscator::all()
    .with_unsorted_tables()        // emit sort-dependent metadata tables unsorted
    .with_decoy_stream()           // append an unreferenced decoy metadata stream
    .with_shadow_heap()            // shadow #Strings with a wrong, same-named decoy
    .with_shrink_data_directories(); // drop the CLR-header data directory
```

Strong-name sign the output with a full SNK (the `signing` feature):

```rust,ignore
use hao::dotnet::SnkKey;
use hao_obf::Obfuscator;

let key = SnkKey::from_snk(&snk_bytes)?;
let signed = Obfuscator::all().with_signing_key(key);
```

- `with_unsorted_tables()` / `with_decoy_stream()` / `with_shadow_heap()` /
  `with_shrink_data_directories()` are metadata tricks that trip naive parsers;
  they apply to output written through `Obfuscator::write`. Each is a thin
  protection under `protections::metadata_tricks` (`UnsortedTables`,
  `DecoyStream`, `ShadowHeap`, `ShrinkDataDirectories`) that registers a
  write-time `WriterHook` from its `Protection::on_write`, so these builders are
  just `add_protection(…)` shorthands — a protection of your own can inject
  metadata tricks the same way.
  - **Unsorted tables / decoy stream** are runtime-legal by construction: the
    CLR re-sorts tables on load and ignores streams whose name it doesn't know.
  - **Shadow heap** emits a second, same-named heap (`#Strings` by default)
    carrying perturbed decoy content *before* the genuine heap. The CoreCLR
    runtime binds the *last* stream of a duplicated name, so the real heap wins
    and the image runs; a parser that binds the *first* (dnlib, and dnSpy /
    de4dot built on it) reads the decoy and resolves every index into garbage.
  - **Shrink data directories** lowers the PE optional header's
    `NumberOfRvaAndSizes` so the CLR-runtime-header directory (index 14) is no
    longer advertised; a tool that locates the metadata through that directory
    must fall back to scanning for the `BSJB` root. Verified to run on CoreCLR
    (Linux) and the Windows PE loader (win-x64 under wine); hao reads it back
    with `MetadataLoadOptions::with_recover_clr_header(true)`.
- `with_signing_key(key)` signs the written image for real (behind the `signing`
  feature, which enables `hao/signing`). Without a key, a module that already
  carries a strong-name public key — e.g. a compressor stub that inherited one —
  is **delay-signed** so the signature slot and flag are in place for a later
  `sn -R`.

## Command line

The crate is also a binary. With no `--only`, it runs the default set
(`Obfuscator::all`); the opt-in protections (`constant-pool`, `anti-dump`,
`opaque-field-predicates`, `vm`, `body-encryption`, `resources`, `anti-tamper`,
`integrity`, `unsorted-tables`, `decoy-stream`, `compressor`) are run only when
named. `--without` takes names out of either set. Output goes through `Obfuscator::write`, so write-side
protections (anti-tamper's trailer) are applied.

```sh
cargo run -p hao-obf -- input.dll -o protected.dll          # default protections
cargo run -p hao-obf -- input.dll --only rename,control-flow --cf-mode jump
cargo run -p hao-obf -- input.dll --without typescramble --rename-public
cargo run -p hao-obf -- input.dll --only vm --vm-scope Compute,Helper
cargo run -p hao-obf -- input.dll --only anti-tamper --tamper-action failfast:nope -v
```

Options:

- `-o/--output <path>`, `--seed <n>`, `--only <list>`, `--without <list>`,
  `--symbols <path>`, `-v/--verbose`, `-h/--help`.
- `--rename-public`, `--rename-mode short|sequential|confusable`,
  `--rename-reuse`, `--no-rename-params` — rename configuration.
- `--const-buffer`, `--const-per-site-key` — constant-encryption storage.
- `--cf-mode keyed|switch|jump` — control-flow mode.
- `--arith-depth <n>` — max `add`/`sub`/`xor` steps per mutated integer literal.
- `--proxy-mode forwarder|delegate` — reference-proxy mode.
- `--ts-level conservative|moderate|aggressive|max` — TypeScramble level.
- `--tamper-action exit[:code]|failfast[:msg]` — anti-tamper / integrity response.
- `--vm-scope <name,...>` — method names to virtualize; **required** to run
  `vm` (an unscoped `vm` would virtualize the whole module and is refused).
- `--meta-tricks <name,...>` — write-time metadata tricks: `unsorted-tables`,
  `decoy-stream`, `shadow-heap`, `shrink-data-directories`.
- `--sign <snk>` — strong-name sign the output with a full SNK (feature `signing`).

Default protection names (no `--only`): `arithmetic`, `constants`, `mba`,
`interleaved-mba`, `reference-proxy`, `field-proxy`, `rename`, `anti-debug`,
`control-flow`, `opaque-predicates`, `typescramble`, `anti-ildasm`. Opt-in
passes: `constant-pool`, `anti-dump`, `opaque-field-predicates`, `vm`,
`resources`, `anti-tamper`, `integrity`, `unsorted-tables`, `decoy-stream`,
`compressor`, `body-encryption` (with the `body_encryption` feature).

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao-obf/latest/hao_obf/). Start with
[`Obfuscator`](https://docs.rs/hao-obf/latest/hao_obf/struct.Obfuscator.html), then
[`protections`](https://docs.rs/hao-obf/latest/hao_obf/protections/index.html) and
[`pipeline`](https://docs.rs/hao-obf/latest/hao_obf/pipeline/index.html).

The `integrity` feature (on by default) enables the Integrity protection; it
pulls in `rsa`/`sha2`/`rand` for build-time signing (the runtime check is
BCL-only). Disable it with `--no-default-features` for a dependency-light build.

The `compressor` feature (on by default) enables the Compressor packer; it pulls
in `flate2` for build-time DEFLATE compression (the runtime decompression is
BCL-only, via `System.IO.Compression.DeflateStream`). Disable it with
`--no-default-features`.

The `body_encryption` feature (off by default) enables the Body-encryption
protection. It adds no build dependencies (the shared LCG keystream is reused)
and the runtime decrypt-and-rebuild is BCL-only (`DynamicMethod` /
`DynamicILInfo.SetCode`), but it is **.NET Core / CoreCLR only** and applies to a
restricted method shape — see the Body-encryption row above.

The `signing` feature (off by default) enables the strong-name write path
(`Obfuscator::with_signing_key` and the automatic delay-sign of a module that
carries a public key), turning on `hao/signing` and its RSA/SHA deps. Both paths
are behind the feature; delay-signing just needs no private key (a public-only
key reserves the slot and sets the flag), while a real signature needs a full
SNK.

The `reflect` feature adds facet reflection roots, as in [hao](../../core/hao#reflection).

[`pipeline::Protection`]: https://docs.rs/hao-obf/latest/hao_obf/pipeline/trait.Protection.html
[`pipeline::Context`]: https://docs.rs/hao-obf/latest/hao_obf/pipeline/struct.Context.html
