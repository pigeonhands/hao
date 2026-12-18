hao
=======

(verb) (-a) to catch in a net, fish (with a net). 
> Kua taha ngā rā i hao ai i te ika o te moana, o te wai māori. / The days have passed to net the fish of the ocean and fresh water. 


<!-- [![Actions][actions-badge]][actions-url] -->

[![github-badge]][github-link]
[![crates-hao-badge]][crates-hao]
[![docs][docs-hao-badge]][docs-hao]
![License][license-badge]

[license-badge]:https://img.shields.io/crates/l/hao.svg?style=for-the-badge
[github-badge]: https://img.shields.io/badge/github-pigeonhands/hao-8da0cb?style=for-the-badge&labelColor=555555&logo=github
[github-link]: https://github.com/pigeonhands/hao
[actions-badge]: https://img.shields.io/github/actions/workflow/status/pigeonhands/hao/ci.yml?branch=master&style=for-the-badge
[actions-url]: https://github.com/pigeonhands/hao/actions
[crates-hao-badge]: https://img.shields.io/crates/v/hao.svg?style=for-the-badge&color=fc8d62&logo=rust
[crates-hao]: https://crates.io/crates/hao
[docs-hao-badge]: https://img.shields.io/badge/docs.rs-hao-66c2a5?style=for-the-badge&labelColor=555555&logo=docs.rs
[docs-hao]: https://docs.rs/hao


-----

Tools for working with .NET assemblies and runtimes from Rust.

The crates are grouped by workspace folder.

### `core/` — the library and its macros

| crate | version | docs | |
|---|---|---|---|
| [`hao`](core/hao) | [![](https://img.shields.io/crates/v/hao.svg?label=)](https://crates.io/crates/hao) | [docs.rs](https://docs.rs/hao) | read, edit, create and write .NET assemblies (like dnlib / Mono.Cecil) |
| [`hao-macros`](core/hao-macros) | [![](https://img.shields.io/crates/v/hao-macros.svg?label=)](https://crates.io/crates/hao-macros) | [docs.rs](https://docs.rs/hao-macros) | the IL-authoring proc macros (`managed_body!`, `dotnet_class!`, `callchain!`, `#[derive(DotnetObject)]`) used by `hao` |

### `tools/` — static analysis and transformation

| crate | version | docs | |
|---|---|---|---|
| [`hao-obf`](tools/hao-obf) | [![](https://img.shields.io/crates/v/hao-obf.svg?label=)](https://crates.io/crates/hao-obf) | [docs.rs](https://docs.rs/hao-obf) | obfuscate .NET assemblies: rename, control-flow, encryption (work in progress) |
| [`hao-deob`](tools/hao-deob) | [![](https://img.shields.io/crates/v/hao-deob.svg?label=)](https://crates.io/crates/hao-deob) | [docs.rs](https://docs.rs/hao-deob) | statically deobfuscate .NET assemblies: undo control-flow flattening and string/constant encryption (ConfuserEx, hao-obf, Agile.NET, Babel, …) |
| [`hao-vm`](tools/hao-vm) | [![](https://img.shields.io/crates/v/hao-vm.svg?label=)](https://crates.io/crates/hao-vm) | [docs.rs](https://docs.rs/hao-vm) | sandboxed static IL interpreter: execute a method's IL to fold encrypted constants/strings (powers hao-deob) |

### `runtime/` — hosting and binding a live runtime

| crate | version | docs | |
|---|---|---|---|
| [`hao-runtime`](runtime/hao-runtime) | [![](https://img.shields.io/crates/v/hao-runtime.svg?label=)](https://crates.io/crates/hao-runtime) | [docs.rs](https://docs.rs/hao-runtime) | host CoreCLR or Mono in a Rust process and call managed code |
| [`hao-runtime-macros`](runtime/hao-runtime-macros) | [![](https://img.shields.io/crates/v/hao-runtime-macros.svg?label=)](https://crates.io/crates/hao-runtime-macros) | [docs.rs](https://docs.rs/hao-runtime-macros) | `bind!` generates Rust bindings to a .NET assembly |

### `game/` — Il2Cpp, Godot and overlays

| crate | version | docs | |
|---|---|---|---|
| [`hao-il2cpp`](game/hao-il2cpp) | [![](https://img.shields.io/crates/v/hao-il2cpp.svg?label=)](https://crates.io/crates/hao-il2cpp) | [docs.rs](https://docs.rs/hao-il2cpp) | read Unity Il2Cpp games and generate assemblies for them (work in progress) |
| [`hao-il2cpp-runtime`](game/hao-il2cpp-runtime) | [![](https://img.shields.io/crates/v/hao-il2cpp-runtime.svg?label=)](https://crates.io/crates/hao-il2cpp-runtime) | [docs.rs](https://docs.rs/hao-il2cpp-runtime) | hook and call into Il2Cpp games from inside the game, like MelonLoader |
| [`hao-il2cpp-unity`](game/hao-il2cpp-unity) | [![](https://img.shields.io/crates/v/hao-il2cpp-unity.svg?label=)](https://crates.io/crates/hao-il2cpp-unity) | [docs.rs](https://docs.rs/hao-il2cpp-unity) | typed Unity wrappers (game objects, UI, scenes) for Il2Cpp mods, and example mods |
| [`hao-godot`](game/hao-godot) | [![](https://img.shields.io/crates/v/hao-godot.svg?label=)](https://crates.io/crates/hao-godot) | [docs.rs](https://docs.rs/hao-godot) | typed Godot/.NET (CoreCLR) interop and texture extraction for game mods |
| [`hao-mono-unity`](game/hao-mono-unity) | [![](https://img.shields.io/crates/v/hao-mono-unity.svg?label=)](https://crates.io/crates/hao-mono-unity) | [docs.rs](https://docs.rs/hao-mono-unity) | typed Mono/Unity wrappers (transforms, components, textures) for native mods, the Mono counterpart to hao-godot |

### `tests/` — cross-crate test crates (not published)

| crate | version | docs | |
|---|---|---|---|
| [`hao-roundtrip`](tests/hao-roundtrip) | — | — | read→write→reload round-trip, writer identity, fuzz regressions and difficult-module tests |
| [`hao-runtime-tests`](tests/hao-runtime-tests) | — | — | binding tests |
| [`hao-wasm-tests`](tests/hao-wasm-tests) | — | — | WebAssembly target tests |

hao's PE handling comes from [pewter](https://github.com/pigeonhands/pewter).

## Tests

```sh
cargo test --workspace
cargo test --workspace --release -- --include-ignored   # also rewrites the installed .NET framework
```

Tests that need the dotnet SDK, Mono, or game files skip themselves when those aren't available.
