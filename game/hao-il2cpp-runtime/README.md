# hao-il2cpp-runtime

[![crates.io](https://img.shields.io/crates/v/hao-il2cpp-runtime.svg)](https://crates.io/crates/hao-il2cpp-runtime) [![docs.rs](https://img.shields.io/docsrs/hao-il2cpp-runtime)](https://docs.rs/hao-il2cpp-runtime) [![license](https://img.shields.io/crates/l/hao-il2cpp-runtime.svg)](https://github.com/pigeonhands/hao)

Hook and call into a Unity Il2Cpp game from inside its process.

A mod is a `cdylib` that gets loaded into the game. `on_init` runs once the game's Il2Cpp
runtime has started; from there, classes and methods are found by name through the game's own
`il2cpp_*` API, and methods are hooked with [`hooking`](https://crates.io/crates/hooking).

```rust
use hao_il2cpp_runtime::{Object, Original};

// Runs `load` when the game loads the library.
#[used]
#[link_section = ".init_array"]
static LOAD: extern "C" fn() = load;

extern "C" fn load() {
    hao_il2cpp_runtime::on_init(|il2cpp| {
        let health = il2cpp.class("Assembly-CSharp", "Assets.Scripts.Inventory__Items__Pickups", "PlayerHealth")?;
        // `int PlayerHealth.Heal(float amount, bool allowOverheal)`: the instance comes first.
        health.method("Heal", 2)?.hook(|this: Object, amount: f32, overheal: bool, original: Original<_, i32>| {
            original.call((this, amount * 2.0, overheal))
        })?;
        Ok(())
    });
}
```

The closure's types are checked against the method's real signature when the hook is installed,
and a mismatch is an `Error::Signature` rather than a crash. Arguments and return values are
Rust primitives for the matching .NET ones, `Object` for references other than strings,
`Il2CppString` for strings, `SystemType` for `System.Type` (so `M(Type)` and `M(string)`
overloads are told apart) and `*mut c_void` for pointers and `ref` parameters. `Method::call`
calls a method the same way, and `Class::methods` lists every overload with its
`Method::signature`. Calling or hooking a method without compiled code (abstract, a generic
definition, stripped) is an error, not a jump to null. Managed exceptions pass through hooks;
a Rust panic in a hook callback ends the process rather than unwind into the game.

`Method::hook_void_block` switches a `void` method off and on, and `Method::hook_generic` hooks
a method of any signature: its callback gets the saved argument registers and, for each
parameter, a `ParamSlot` saying which register or stack slot the calling convention of the
game's code (System V or Windows x64) puts it in, value types placed by the layout of their
fields.

The same description is there to use directly: `Method::native_signature` is the C signature of
a method's compiled code (`this` first for an instance method, each parameter as the C type it
is passed as, the trailing `MethodInfo*`, and the return type) as a `native::Signature`, from
which `native::abi::CallPlan` with `native_abi_flavor()` places every argument and says whether
the result comes back through a hidden pointer. `Method::native_arguments` lists the same
arguments (without the `MethodInfo*`) with each one's name and what it is, and
`Method::native_return` does so for the result: a `bool`, an integer, a float, a managed
object, an address that is not an object's (a `ref` parameter, a pointer) or a struct by value:

```rust,no_run
use hao_il2cpp_runtime::{Il2Cpp, Result};

fn print_arguments(il2cpp: &'static Il2Cpp) -> Result<()> {
    let heal = il2cpp.class("Assembly-CSharp", "Game", "PlayerHealth")?.method("Heal", 2)?;
    for argument in heal.native_arguments()? {
        println!("{}: {:?} as {:?}", argument.name, argument.kind, argument.native_type);
    }
    println!("returns {:?}", heal.native_return()?.kind);
    Ok(())
}
```

`Class::value_layout` gives a value type's size,
alignment and each instance field's offset, size and C type, and `Il2Cpp::native_type` the C
type of any `Il2CppType*`. These are x86-64 only, like `hook_generic`.

Fields can be used at a type that is only known when the mod runs: `Field::value_type` gives the
C type and the kind of value, `Field::read_value` reads it as a `native::Value`, and
`Field::write_value` writes one, a struct whole and at its real size. A value of another type or
size is an `Error::Value`; nothing is converted or cut short.

```rust,no_run
use hao_il2cpp_runtime::{Class, Object, Result};

/// Prints every instance field `class` declares, as `object` has it.
///
/// # Safety
/// `object` must be an instance of `class`.
unsafe fn print_fields(class: Class, object: Object) -> Result<()> {
    for field in class.fields().filter(|field| !field.is_static()) {
        println!("{} = {:?}", field.name(), unsafe { field.read_value(Some(object)) }?);
    }
    Ok(())
}
```

`Method::invoke_values` does the same for a call: each argument is an `InvokeValue`, a
`native::Value` or an `Object`, checked against its parameter before the method runs. A `ref`
parameter takes the address of a variable, whose type `Method::by_ref_parameter_type` gives,
and a managed exception comes back as an error:

```rust,no_run
use hao_il2cpp_runtime::{InvokeValue, Method, Object, Result};
use native::Value;

/// Calls an instance method that takes numbers, whatever their types are.
///
/// # Safety
/// `this` must be an instance of the method's class.
unsafe fn call_with_numbers(method: Method, this: Object, numbers: &[f64]) -> Result<InvokeValue> {
    let types = method.native_arguments()?.into_iter().skip(1); // `this` comes first
    let arguments: Vec<InvokeValue> = types
        .zip(numbers)
        .filter_map(|(argument, &number)| Value::from_float(&argument.native_type, number))
        .map(InvokeValue::from)
        .collect();
    unsafe { method.invoke_values(Some(this), &arguments) }
}
```

A method's signature is also available in parts, not only as the string: `Method::name`,
`is_instance`, `return_type_name`, and `parameters` (each a `Parameter` with its `name` and
`type_name`, or `parameter_type_name(i)` / `parameter_name(i)`). `signature` is built from these.

Methods are usually found by name, but `Il2Cpp::method(image, token)` resolves one by the
metadata token [`hao-il2cpp`](../hao-il2cpp) emits — the identity carried by its generated
assemblies, and what `Binary::method_pointer` maps to a static address offline. It's the online
mirror, so a token read from those assemblies (or shown in ILSpy) calls live:

```rust
use hao_il2cpp_runtime::{Il2Cpp, Object, Result};

// `token` is the MethodDef token hao-il2cpp emits for the method.
fn heal(il2cpp: &'static Il2Cpp, token: u32, player: Object) -> Result<i32> {
    let heal = il2cpp.method("Assembly-CSharp", token)?;
    heal.call((player, 10.0f32, true)) // instance first, typed + checked
}
```

## Structs and objects

Managed structs are passed as `#[repr(C)]` Rust structs that implement `Il2CppValue`:

```rust
use hao_il2cpp_runtime::{Il2CppValue, TypeInfo};

#[repr(C)]
#[derive(Clone, Copy)]
struct Vector2 { x: f32, y: f32 }

unsafe impl Il2CppValue for Vector2 {
    fn matches(ty: TypeInfo) -> bool {
        ty.is_value_type("UnityEngine", "Vector2")
    }
}
```

Enums are passed as their underlying integer. The garbage collector doesn't scan Rust memory, so
objects kept between calls should be held through a `GcHandle`. An `Object` comes from the
runtime (a hook argument, a return value, `Class::new_object`); one for an address from elsewhere
is made with the `unsafe` `Object::from_ptr`. An object known to be a string or a
`System.Type` becomes an `Il2CppString` or a `SystemType` with their `unsafe` `from_object`,
and `as_object` goes the other way.

## Fields, arrays and raw hooks

- `Method::hook_raw` takes an `extern "C"` detour instead, with Il2Cpp's hidden `MethodInfo*` as
  the last parameter. `original!` gets the original function and must be the first thing the
  detour does: it reads the trampoline address from registers the hook sets.
- `Class::fields` and `Class::field` give each field with its `name`, `type_name`, `offset` and
  `is_static`; `Field::read`/`write` read and write it on an object (`Class::field_offset` with
  `read_field`/`write_field` do the same by offset), and `Field::read_static`/`write_static` on
  the class for a static field. `Field::write_object` is the one to store an object with: it tells
  a collector that works while the game runs, and does static fields as the runtime wants them.
- `Class::parent` and `Class::is_subclass_of` walk the class hierarchy, and
  `Il2Cpp::class_from_type` gives the class of a field's or parameter's type.
- `Array<T>` reads a managed `T[]` (`len`, `get`, `to_vec`), and the `unsafe` `Array::new` makes one
  from a slice.
- A managed exception unwinds out of `Method::call`. `Method::runtime_invoke` calls through `il2cpp_runtime_invoke`, which returns it as `Error::Exception` instead, as
  `Method::invoke_values` does.
## Threads and the start of the runtime

Code that runs whenever it likes, on a thread of its own, asks for the runtime when it needs it:

```rust
use hao_il2cpp_runtime::{Error, Il2Cpp, Result};

/// How many assemblies the game has, or `None` while it is still starting.
fn assembly_count() -> Result<Option<usize>> {
    match Il2Cpp::started_attached() {
        Ok(il2cpp) => Ok(Some(il2cpp.assemblies().len())),
        Err(Error::NotFound(_) | Error::NotStarted) => Ok(None),
        Err(error) => Err(error),
    }
}
```

- A thread the game didn't start calls `Il2Cpp::attach_thread` before it runs managed code and
  `detach_thread` before it ends. `init_thread` is the thread that ran `il2cpp_init`: Unity's
  main thread.
- A thread can stay attached until the game quits. The game's `il2cpp_shutdown`, which would wait
  for it for good, is hooked by the first `attach_thread` and left out while such a thread is there.
- `Il2Cpp::started()` gives the runtime once the game has started it, and `Error::NotStarted`
  before (`Error::NotFound` while the game binary isn't loaded), for code that asks when it needs
  it instead of waiting with `on_init`;
  `Il2Cpp::started_attached()` attaches the calling thread too.
- `Il2Cpp::has_started()` tells whether `il2cpp_init` has returned, for code that polls. Attaching a
  thread before then aborts the game.
- `on_init` also runs straight away if the mod is injected after the game's Il2Cpp runtime has
  already started (it attaches the injecting thread first), not only when loaded before it.
- `Il2Cpp::load` + `init_standalone` run a game's Il2Cpp runtime without Unity, which is how the
  tests work. Only code that doesn't call into Unity can run that way.

This crate is the engine-agnostic layer. [`hao-il2cpp-unity`](../hao-il2cpp-unity) builds typed
wrappers for Unity on top of it (game objects, UI, scenes, logging) and has the example mods.

## Examples

Both run a game's Il2Cpp runtime in a normal process, without Unity:

```sh
cargo run -p hao-il2cpp-runtime --example call_methods -- <game folder>
cargo run -p hao-il2cpp-runtime --example hook_methods -- <game folder>
```

- [`call_methods`](examples/call_methods.rs): lists a class's methods with their signatures, picks
  an overload and calls it.
- [`hook_methods`](examples/hook_methods.rs): hooks `String.Concat` with closures that change
  its arguments or replace its result, then removes the hooks.

Mods are loaded by adding `LD_PRELOAD=/path/to/libmy_mod.so %command%` to the game's Steam launch
options. Class, method and field names come from the game's metadata, which
[`hao-il2cpp`](../hao-il2cpp)'s `game_info` example shows.

The game binary is found at runtime, whatever it's called (`GameAssembly.so`, `GameAssembly.dll`):
`find_game_assembly(dir)` in a game folder, `loaded_game_assembly()` in the running process, and
`game_assembly_beside_executable()` before it is loaded, which tells an Il2Cpp game from any other
program.

Status: native Linux games with `LD_PRELOAD`. A Windows build of a game running under
Proton is detected and reported as unsupported: its `GameAssembly.dll` is loaded by
Wine rather than `dlopen`, and uses the Windows calling convention.

## Logging

Errors, debug and trace messages (the game binary being found, `il2cpp_init`, hooks being
installed and removed, lookups) go through [`tracing`](https://crates.io/crates/tracing). Nothing
is printed unless the mod installs a subscriber, e.g. with `tracing-subscriber`:

```rust
use tracing_subscriber::EnvFilter;

let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
let _ = tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).try_init();
```

Then `RUST_LOG=hao_il2cpp_runtime=debug` in the game's launch options shows what hao is doing.

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao-il2cpp-runtime/latest/hao_il2cpp_runtime/): the crate page covers hooking and
calling, with [`Api`](https://docs.rs/hao-il2cpp-runtime/latest/hao_il2cpp_runtime/struct.Api.html) for the raw `il2cpp_*`
exports. The `reflect` feature adds facet reflection roots, as in [hao](../../core/hao#reflection).

## Tests

`HAO_IL2CPP_GAME=/path/to/game cargo test -p hao-il2cpp-runtime` loads the game's Il2Cpp runtime
into the test process, hooks `String.Concat` and `Int32.Parse` with raw and typed hooks, reads
static fields, arrays and the class hierarchy, and checks Unity struct and enum types; another test
reads and writes fields of every kind and calls methods with values of every kind. Without the
variable those tests skip; the others hook functions of the test process itself.
