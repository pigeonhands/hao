# hao-roundtrip

Round-trip correctness harness for `hao`: read a large set of real-world
assemblies, write each one back, reload it, and assert that

- the reloaded module is **semantically identical** (same types, fields, methods,
  and method lengths), and
- the write is a **fixed point** (writing the reloaded module reproduces the first
  write byte for byte).

It also carries a **read-equivalence oracle** (the `oracle` module): small modules
built in code with hao's writer are dumped to a canonical JSON by both hao and
Microsoft's `System.Reflection.Metadata` (the `srmdump/` C# tool). The SRM dump is
committed as a golden under `goldens/`, and a plain `cargo test` diffs hao's dump
against it — so hao's reader is cross-checked against the canonical one without
needing the `dotnet` SDK at test time.

The corpus is never committed. It comes from two sources, both resolved at test
time:

- the installed **.NET shared framework** (via `DOTNET_ROOT` or the standard
  install locations), and
- a curated, version-pinned set of **NuGet packages**, fetched into a `target/`
  cache with the `dotnet` SDK on first run.

## Running

```sh
# Quick, offline: the smallest handful of framework assemblies.
cargo test -p hao-roundtrip

# Full sweeps (large; NuGet needs the dotnet SDK and network on first run).
cargo test -p hao-roundtrip -- --ignored --nocapture
```

Each sweep prints how many assemblies round-tripped. Tests skip cleanly when the
framework or the `dotnet` SDK is absent.
