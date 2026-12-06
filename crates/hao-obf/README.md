# hao-obf

[![crates.io](https://img.shields.io/crates/v/hao-obf.svg)](https://crates.io/crates/hao-obf) [![docs.rs](https://img.shields.io/docsrs/hao-obf)](https://docs.rs/hao-obf) [![license](https://img.shields.io/crates/l/hao-obf.svg)](https://github.com/pigeonhands/hao)

Obfuscate .NET assemblies with [`hao`](../hao), reimplementing [ConfuserEx](https://github.com/mkaring/ConfuserEx)'s
protection algorithms as pure IL and metadata transforms. Load a module, apply protections, write
it back — no GUI, no managed C# runtime shim: every helper a protection needs is emitted as IL (or
calls the BCL) by hao itself.

It is the counterpart of a hao-based deobfuscator: output is stamped and ConfuserEx-shaped, so a
deobfuscator can detect and reverse it (the two validate each other round-trip).

**Work in progress.** Planned, in order:

- [ ] **Rename** — types, methods, fields and more, with references fixed up; decodable and
      reversible name modes with a `symbols.map`
- [ ] **Control flow** — switch-dispatcher flattening with an opaque-predicate key transform,
      honoring exception-handler regions (pure IL, semantics preserved)
- [ ] Constants (string/number encryption), Resources, Anti-ILDasm, Reference Proxy
- [ ] `confuserex-faithful` feature: byte-level ConfuserEx output (exact key math, real LZMA
      blob) so de4dot(Ex) reverses it 1:1

```rust
use hao::prelude::*;
use hao_obf::Obfuscator;

let mut module = Module::from_path_no_resolve("input.dll")?;
Obfuscator::confuserex().obfuscate(&mut module)?;
module.write_to_path("protected.dll")?;
```

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao-obf/latest/hao_obf/). Start with
[`Obfuscator`](https://docs.rs/hao-obf/latest/hao_obf/struct.Obfuscator.html).

The `reflect` feature adds facet reflection roots, as in [hao](../hao#reflection).
