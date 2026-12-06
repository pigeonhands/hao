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
- [x] abstract-interpretation IL emulator (`emul`): folds constant arithmetic/bitwise/conversions
      over a model stack; loads and calls yield `Unknown` (per-bit valid masks still to come)
- [x] control-flow simplification (`cflow`): resolve statically-known branches/switches, remove
      dead blocks, to a fixpoint
- [x] the `Deobfuscator` pipeline (detect → per-method passes → cleanup) and detector registry
- [x] ConfuserEx: detection + switch control-flow unflattening (non-predicate mode)
- [ ] ConfuserEx: string + constant decryption, predicate/keyed flattening, proxy-call
      restoration, resource decryption, LZMA module unpack
- [ ] constant folding writeback + thin forwarder-method inlining

```rust
use hao::Module;
use hao_deob::deobfuscate;

// Load a protected assembly, detect its obfuscator, apply the deobfuscation
// passes, and write the cleaned assembly back out.
let module = Module::from_path("Protected.dll")?;
let clean = deobfuscate(module)?;
clean.write_to_path("Clean.dll")?;
```
