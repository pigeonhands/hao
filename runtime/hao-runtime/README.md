# hao-runtime

[![crates.io](https://img.shields.io/crates/v/hao-runtime.svg)](https://crates.io/crates/hao-runtime) [![docs.rs](https://img.shields.io/docsrs/hao-runtime)](https://docs.rs/hao-runtime) [![license](https://img.shields.io/crates/l/hao-runtime.svg)](https://github.com/pigeonhands/hao)

Host the .NET runtime in a Rust process and call into managed code.

| feature | runtime | needs |
|---|---|---|
| `coreclr` (default) | .NET 8+, loading `libcoreclr` directly | a .NET install (`DOTNET_ROOT` or the standard locations) |
| `mono` | the Mono embedding API, as used by Unity | `libmonosgen-2.0` (system Mono, or a game's own Mono) |

```rust
use hao_runtime::Runtime;

let runtime = Runtime::coreclr()?;
runtime.load_assembly("MyLib.dll")?;

// A static [UnmanagedCallersOnly] method.
let add = runtime.function_pointer("MyLib", "MyLib.Exports", "Add")?;
let add: extern "C" fn(i32, i32) -> i32 = unsafe { std::mem::transmute(add) };
assert_eq!(add(40, 2), 42);
```

With Mono, any static method can be called, and the pointer it returns takes an extra trailing
`*mut *mut c_void` argument that receives an exception:

```rust
let runtime = Runtime::mono(&MonoOptions {
    library: Some("MyGame/MonoBleedingEdge/EmbedRuntime/mono-2.0-bdwgc.dll".into()),
    ..Default::default()
})?;
```

- `method_pointer` returns a native-callable pointer to a static method whether or not it is
  `[UnmanagedCallersOnly]`, by JIT-compiling it (via reflection on CoreCLR, `mono_compile_method`
  on Mono). IL you patch before loading takes effect when the method is compiled. Unlike
  `function_pointer` it has no trailing exception argument, so a managed exception crosses it
  unhandled.
- `call` is a typed, marshalling call over such a pointer: the argument tuple and return type are
  ordinary Rust types, dispatched through a correctly typed `extern "C"` function, so `f32`/`f64`
  arguments land in floating-point registers — unlike the raw `invoke`, which packs every argument
  into integer slots and so can't pass floats. It marshals every integer width, `f32`/`f64`,
  `bool`, raw pointers and `ClrObject` (a managed object by address); `new_managed_string` /
  `read_managed_string` convert strings. Arbitrary value-type structs are out of scope.

  ```rust
  let add = runtime.method_pointer("MyLib", "MyLib.Exports", "Mix")? as usize;
  let sum: f64 = runtime.call(add, (2i32, 3.5f64, 1.25f32))?;
  ```
- `hook_method` (CoreCLR, x86-64) hooks a method that is *already compiled*, by name: it resolves
  `Ns.Type::Method`, compiles it, finds its native body and patches it to run a typed closure that
  gets the arguments (the instance first for instance methods) and an `Original` for calling the
  original code. The closure is checked against the method's real signature, and it is called
  through a managed stub, like a P/Invoke: it can allocate, call back into managed code and resolve
  bindings while other threads collect garbage, with its object arguments pinned. An exception from
  the original goes on to the managed caller. `hook_method_raw` installs a detour with no stub in
  between, for code that does none of that. This complements the pre-load IL
  rewrite (`rewrite`, the `hook_managed` example), which edits a method before it is ever compiled.

  ```rust
  let hook = runtime.hook_method(
      "Game", "Game.Player", "TakeDamage",
      |health: i32, amount: i32, original: Original<_, i32>| original.call((health, amount / 4)),
  )?;
  ```
  The runtime recompiles a method that is called often, which would replace the code a hook is in.
  While a method is hooked its recompilation is refused, so the hook keeps running (.NET 8 to 10,
  by hooking the JIT). Callers the method was inlined into still don't run it. A runtime you start
  yourself can also be told not to recompile anything, with `CoreClrOptions::tiered_compilation`:

  ```rust
  let runtime = Runtime::coreclr_with(&CoreClrOptions {
      tiered_compilation: Some(false),
      ..Default::default()
  })?;
  ```
- On CoreCLR, `Binding::call*` and `invoke` pick how to enter managed code from the calling
  thread's GC mode (the `gc_mode` module): from a Rust thread, a hook or a P/Invoke callback they go
  through `[UnmanagedCallersOnly]` helpers that make the GC transition and report a managed
  exception as `Error::Managed`; inside a raw detour, already in cooperative mode, they call the
  method directly. Lookups can't run inside a raw detour, so resolve the bindings it uses
  beforehand:

  ```rust
  runtime.resolve_all(&[&GET_NAME, &GET_PARENT])?;
  ```
- `load_assembly_bytes` loads an assembly from memory, and `load_module` (the `hao` feature, on
  with `coreclr`) loads a [`hao`](../hao) `Module` you built or edited without writing a file.
- CoreCLR is configured in memory: nothing is written to disk, and no `.runtimeconfig.json` is
  needed.
- `Runtime::mono_attach` attaches to a Mono runtime already running in the process, for a mod
  loaded into a Unity Mono game (point `MonoOptions.library` at the game's own Mono, or leave it
  unset to find a loaded Mono by its usual names). It never loads a Mono itself, so it fails when
  none is running. Loading assemblies and calling methods then work as usual. For a CoreCLR game,
  `attach::on_clr_init` captures the game's host as it starts (or once it has started) and
  `ClrHost::attach` builds a `Runtime` on it.
- Only one runtime of each kind can run per process, so `Runtime::coreclr()` and
  `Runtime::mono()` return the existing instance when called again.
- On Mono, threads have to be attached before running managed code. `attach_thread` does this,
  and generated bindings call it for you.
- On Mono, overloads can be picked by parameter types, not only by count:
  `find_method_from_loaded_sig` (or `Binding::with_params`) matches the full parameter list.
- On Mono, `invoke_method` calls a method through `mono_runtime_invoke` rather than a native
  pointer. Each argument is passed by address and value-type returns come back boxed, so structs
  like `Rect` need no per-platform ABI handling, and a thrown exception becomes `Error::Managed`.
  `object_method` resolves a method on an object's runtime class (this reaches instantiated
  generic types), and `new_object` allocates an instance whose `.ctor` you then invoke.

Calling methods by hand is fiddly; [`hao-runtime-macros`](../hao-runtime-macros) generates safe
bindings instead. The `bindings` module holds the support code those bindings use.

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao-runtime/latest/hao_runtime/). Start with
[`Runtime`](https://docs.rs/hao-runtime/latest/hao_runtime/struct.Runtime.html), then:

| | |
| --- | --- |
| [`call`](https://docs.rs/hao-runtime/latest/hao_runtime/call/index.html) | typed, marshalling calls into managed methods |
| [`gc_mode`](https://docs.rs/hao-runtime/latest/hao_runtime/gc_mode/index.html) | which GC mode the calling thread is in, and how calls pick their route from it |
| [`hook`](https://docs.rs/hao-runtime/latest/hao_runtime/hook/index.html) | by-name typed hooking of already-compiled methods (CoreCLR, x86-64) |
| [`attach`](https://docs.rs/hao-runtime/latest/hao_runtime/attach/index.html) | attach to a game's already-running CoreCLR from a native mod |
| [`rewrite`](https://docs.rs/hao-runtime/latest/hao_runtime/rewrite/index.html) | rewrite an assembly's IL with hao before the runtime JITs it |
| [`jit`](https://docs.rs/hao-runtime/latest/hao_runtime/jit/index.html) | call JIT'd methods and resolve precode |
| [`bindings`](https://docs.rs/hao-runtime/latest/hao_runtime/bindings/index.html) | support for `bind!` from [`hao-runtime-macros`](../hao-runtime-macros) |
| [`profiler`](https://docs.rs/hao-runtime/latest/hao_runtime/profiler/index.html) | a minimal CoreCLR profiler |
| [`console`](https://docs.rs/hao-runtime/latest/hao_runtime/console/index.html) | a console for an injected mod's logs |

| Feature | Default | |
| --- | --- | --- |
| `coreclr` | yes | the CoreCLR backend |
| `mono` | | the Mono backend |
| `hao` | (with `coreclr`) | `Runtime::load_module` for modules built or edited with hao |
| `reflect` | | facet reflection roots, as in [hao](../hao#reflection) |

## Examples

```sh
cargo run -p hao-runtime --example generate_and_call
cargo run -p hao-runtime --example patch_in_memory
cargo run -p hao-runtime --example hook_managed
cargo run -p hao-runtime --features mono --example mono
```

- [`generate_and_call`](examples/generate_and_call.rs): builds a class with hao (arithmetic, a
  call into `System.Math`, and a loop built with the IL emitter), loads it and calls it.
- [`patch_in_memory`](examples/patch_in_memory.rs): reads an assembly, patches two methods' IL,
  and loads the patched copy next to the original to compare them.
- [`hook_managed`](examples/hook_managed.rs): hooks managed methods with Rust functions, like
  Harmony prefixes and postfixes, by rewriting their IL to call a native function pointer.
- [`mono`](examples/mono.rs): the Mono backend, including a call that throws.
- [`call_any_method`](examples/call_any_method.rs): calls plain static methods (no `[UnmanagedCallersOnly]`) with `method_pointer`, including one whose IL was patched before loading.
- [`mono_attach`](examples/mono_attach.rs): attaches to a Mono runtime already running in the process and calls into it.
