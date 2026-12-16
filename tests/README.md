# tests

Integration test harnesses that aren't published to crates.io.

- [`hao-roundtrip`](hao-roundtrip) — reads, writes, and reloads the .NET shared framework and a curated NuGet corpus, asserting semantic identity and write idempotence.
- [`hao-runtime-tests`](hao-runtime-tests) — binding tests for the runtime crates (CoreCLR/Mono).
- [`hao-wasm-tests`](hao-wasm-tests) — wasm build and behaviour tests for `hao` and `hao-il2cpp`.
