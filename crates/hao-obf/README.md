# hao-obf

[![crates.io](https://img.shields.io/crates/v/hao-obf.svg)](https://crates.io/crates/hao-obf) [![docs.rs](https://img.shields.io/docsrs/hao-obf)](https://docs.rs/hao-obf) [![license](https://img.shields.io/crates/l/hao-obf.svg)](https://github.com/pigeonhands/hao)

Obfuscate .NET assemblies with [`hao`](../hao): common protection techniques implemented as pure
IL and metadata transforms. Load a module, apply protections, write it back — no GUI, no managed
C# runtime shim. Every helper a protection needs is emitted as IL (or calls the BCL) by hao
itself.

It is the counterpart of a hao-based deobfuscator: output is stamped with a marker attribute, so a
deobfuscator can detect and reverse it (the two validate each other round-trip).

**Work in progress.** Planned, in order:

- [x] **Rename** — types, methods and fields, references fixed up via hao's shared handles;
      conservative policy (skips virtual/special/P-Invoke/public-by-default); `Short` and
      `Sequential` name modes. (Vtable-aware renaming of overrides and a `symbols.map` export
      are follow-ups.)
- [x] **Control flow** — switch-dispatcher flattening: each basic block becomes a switch case,
      blocks shuffled, only rerouting where the evaluation stack is empty (pure IL, semantics
      preserved). (Opaque-predicate key transform and exception-handler regions are follow-ups.)
- [x] **Constants (string encryption)** — each `ldstr` becomes `ldstr <encoded>; call Decode`,
      via one injected xor+UTF-8 decoder method (own-format, no plaintext literals). (Number
      encryption, a stronger keystream, and byte-level parity are follow-ups.)
- [ ] Resource encryption, anti-ILDasm, reference proxies

```rust
use hao::prelude::*;
use hao_obf::Obfuscator;

let mut module = Module::from_path_no_resolve("input.dll")?;
Obfuscator::new().obfuscate(&mut module)?;
module.write_to_path("protected.dll")?;
```

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao-obf/latest/hao_obf/). Start with
[`Obfuscator`](https://docs.rs/hao-obf/latest/hao_obf/struct.Obfuscator.html).

The `reflect` feature adds facet reflection roots, as in [hao](../hao#reflection).
