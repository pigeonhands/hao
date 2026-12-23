# hao-runtime-macros

[![crates.io](https://img.shields.io/crates/v/hao-runtime-macros.svg)](https://crates.io/crates/hao-runtime-macros) [![docs.rs](https://img.shields.io/docsrs/hao-runtime-macros)](https://docs.rs/hao-runtime-macros) [![license](https://img.shields.io/crates/l/hao-runtime-macros.svg)](https://github.com/pigeonhands/hao)

`bind!` generates Rust bindings to a .NET assembly, for use with
[`hao-runtime`](../hao-runtime).

Bind an assembly you built — `assembly = "path"` is relative to the crate's `Cargo.toml`:

```rust,ignore
mod my_lib {
    hao_runtime_macros::bind! {
        assembly = "dotnet/MyLib.dll",
    }
}

let runtime = hao_runtime::Runtime::coreclr()?;
let calculator = my_lib::my_lib::Calculator::new(&runtime, 10)?;
assert_eq!(calculator.add(5)?, 15);
```

Or bind an assembly of the installed .NET with `framework = "..."`, which finds it in the
newest .NET at compile time (needs .NET 8+, no SDK) — here, the class library's `StringBuilder`:

```rust,no_run
mod corelib {
    hao_runtime_macros::bind! {
        framework = "System.Private.CoreLib",
        types = ["System.Text.StringBuilder"],
    }
}

use corelib::system::text::StringBuilder;

fn main() -> hao_runtime::Result<()> {
    let runtime = hao_runtime::Runtime::coreclr()?;
    // `StringBuilder(string)` → `new_str` (overloads are named after their params).
    let builder = StringBuilder::new_str(&runtime, "Kia ora")?;
    builder.append_str(" from .NET")?;
    builder.append_char('!' as u16)?; // `char` crosses the boundary as a `u16`
    assert_eq!(builder.object().to_managed_string()?, "Kia ora from .NET!");
    Ok(())
}
```

## Options

| option | |
|---|---|
| `assembly = "path"` | the assembly, relative to the crate's `Cargo.toml`; embedded in the binary |
| `assembly_env = "VAR"` | read the path from an environment variable at compile time, e.g. one set by a build script |
| `framework = "Name"` | an assembly of the installed .NET, e.g. `System.Private.CoreLib` (CoreCLR only) |
| `types = ["Ns.Type", ...]` | only bind these types (`+` for nested types) |

## What gets generated

Each namespace becomes a module (`MyLib.Shapes` → `my_lib::shapes`) and each public,
non-generic class becomes a struct wrapping a `hao_runtime::Object`:

- constructors become `new`
- overloads after the first are named after their parameter types: `append`, `append_i32`,
  `append_str_i32_i32`, `new_str`
- a class whose base class is bound too derefs to it, so it has the base's methods
- static methods take `&Runtime` as their first argument
- instance methods take `&self`
- every call returns `hao_runtime::Result`, with .NET exceptions as `Error::Managed`

| .NET | parameter | return |
|---|---|---|
| `bool`, `int`, `double`, ... | `bool`, `i32`, `f64`, ... | same |
| `char` | `u16` | `u16` |
| `string` | `&str` | `Option<String>` |
| bound class | `&Class` | `Option<Class>` |
| other class / `object` | `&hao_runtime::Object` | `Option<hao_runtime::Object>` |

Methods using anything else are skipped: generic types and methods, structs, arrays, and `ref`/`out`
parameters.

## How it works

The macro reads the assembly with [`hao`](../../core/hao) and builds a small thunk assembly with
`Module::new`: one static wrapper per bound method that converts arguments, makes the call inside
a try/catch, and passes objects as `GCHandle`s. Two variants are embedded in your binary, one
marked `[UnmanagedCallersOnly]` for CoreCLR and one for Mono's unmanaged thunks. At runtime the
library and the thunks are loaded on first use, so calls go straight through function pointers,
with no reflection.

The library's bytes are embedded at compile time and loaded from the binary, so the file
isn't needed at run time (and its build path isn't in the binary). Assemblies the library
depends on aren't embedded: load them into the runtime before the first call.

The source follows those steps: `options.rs` parses the input, `model.rs` picks the types and
methods to bind and names them, `ty.rs` says how each kind of value crosses the native boundary,
`thunks.rs` builds the thunk assembly and `codegen.rs` the Rust code.

## Documentation

[`bind!`](https://docs.rs/hao-runtime-macros/latest/hao_runtime_macros/macro.bind.html) on docs.rs documents every option; the
generated code uses [`hao_runtime::bindings`](https://docs.rs/hao-runtime/latest/hao_runtime/bindings/index.html).

## Examples

```sh
cargo run -p hao-runtime-macros --example corelib
cargo run -p hao-runtime-macros --example regex
```

- [`corelib`](examples/corelib.rs): binds `StringBuilder`, `Path` and `Environment` from .NET's
  class library.
- [`regex`](examples/regex.rs): uses .NET's `Regex`, with typed results, inherited methods and
  exceptions as errors.

Both bind assemblies of the installed .NET with `framework = "..."`, so they need .NET 8+ but no
SDK. [`hao-runtime-tests`](../../tests/hao-runtime-tests) binds a C# library built from source.
