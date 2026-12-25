# hao-runtime

[![crates.io](https://img.shields.io/crates/v/hao-runtime.svg)](https://crates.io/crates/hao-runtime) [![docs.rs](https://img.shields.io/docsrs/hao-runtime)](https://docs.rs/hao-runtime) [![license](https://img.shields.io/crates/l/hao-runtime.svg)](https://github.com/pigeonhands/hao)

Host the .NET runtime in a Rust process and call into managed code.

| feature | runtime | needs |
|---|---|---|
| `coreclr` (default) | .NET 8+, loading `libcoreclr` directly | a .NET install (`DOTNET_ROOT` or the standard locations) |
| `mono` | the Mono embedding API, as used by Unity | `libmonosgen-2.0` (system Mono, or a game's own Mono) |

```rust,no_run
use hao_runtime::Runtime;

fn main() -> hao_runtime::Result<()> {
    let runtime = Runtime::coreclr()?;
    runtime.load_assembly("MyLib.dll")?;

    // A static [UnmanagedCallersOnly] method.
    let add = runtime.function_pointer("MyLib", "MyLib.Exports", "Add")?;
    let add: extern "C" fn(i32, i32) -> i32 = unsafe { std::mem::transmute(add) };
    assert_eq!(add(40, 2), 42);
    Ok(())
}
```

With Mono, any static method can be called, and the pointer it returns takes an extra trailing
`*mut *mut c_void` argument that receives an exception:

```rust,ignore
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
  `read_managed_string` convert strings, on both backends. Arbitrary value-type structs are out of
  scope. Every function that takes a raw method pointer or object address is `unsafe`: nothing
  checks that the pointer is a method with the signature the call assumes. `call` goes straight to
  the pointer, so on CoreCLR, from a thread outside managed code, it is only for a method that
  neither allocates nor waits; a `Binding`, `invoke` or `call_managed` calls any method.

  ```rust
  use hao_runtime::{Result, Runtime};

  fn mix(runtime: &Runtime) -> Result<f64> {
      let mix = runtime.method_pointer("MyLib", "MyLib.Exports", "Mix")? as usize;
      // SAFETY: `Mix` is `static double Mix(int, double, float)`.
      unsafe { runtime.call(mix, (2i32, 3.5f64, 1.25f32)) }
  }
  ```
- A managed exception comes back as `Error::Managed { type_name, message }`, the exception type's
  full name and its `Message`. On CoreCLR every call but the typed `call` catches it. On Mono
  `call_managed`, `invoke_method`, `OriginalCall` and `call_with_handles_keeping_exception` catch
  it; the direct calls (`call`, `invoke`, `try_call_*`, `call_on_handle` and `Binding::call*`
  among them) do not, and an exception ends the process:

  ```rust
  use hao_runtime::{Error, Result, Runtime};

  /// Calls `static int Parse(string)` at `parse` with the managed string at `text`.
  fn parse_or_report(runtime: &Runtime, parse: usize, text: u64) -> Result<()> {
      // SAFETY: `parse` takes one string and `text` is a live one.
      match unsafe { runtime.invoke(parse, &[text]) } {
          Err(Error::Managed { type_name, message }) if type_name == "System.FormatException" => {
              eprintln!("not a number: {message}");
          }
          other => {
              other?;
          }
      }
      Ok(())
  }
  ```
- An object or string a method returns is only safe to hold once the collector knows about it.
  `call_returning_handle` hands the result back as an `ObjectHandle`, rooted before the call
  returns and released when dropped; `call_returning_string` copies a returned `string` out;
  `call_on_handle` calls an instance method on a rooted receiver, and
  `call_on_handle_returning_handle` and `call_on_handle_returning_string` do so for a method
  returning an object or a `string`. A raw address from `invoke` is valid only until the collector
  next runs. `ObjectHandle::from_object_address` roots an object held by address while that
  address is still good (in a raw detour, or inside a no-collection region),
  `ObjectHandle::target_address` reads the object's current address back, and
  `ObjectHandle::try_clone` makes a second, independent handle to the same object.

  ```rust
  use hao_runtime::{ObjectHandle, Result, Runtime};

  /// The entry points of `static Player Create(int)`, `int Player.get_Level()`,
  /// `Weapon Player.get_Weapon()` and `string Weapon.get_Name()`.
  struct Entries {
      create: usize,
      get_level: usize,
      get_weapon: usize,
      get_name: usize,
  }

  fn weapon_of_a_new_player(runtime: &Runtime, entries: &Entries) -> Result<(i32, Option<String>)> {
      // SAFETY: each entry point is called with its method's arguments.
      unsafe {
          let player: ObjectHandle = runtime.call_returning_handle(entries.create, &[7])?;
          let level = runtime.call_on_handle(entries.get_level, &player, &[])? as i32;
          let weapon: ObjectHandle =
              runtime.call_on_handle_returning_handle(entries.get_weapon, &player, &[])?;
          let name = runtime.call_on_handle_returning_string(entries.get_name, &weapon, &[])?;
          Ok((level, name))
      }
  }
  ```
- Dropping an `ObjectHandle` calls the runtime, which not every thread can do at every moment. A
  `SharedObjectHandle` is a counted reference to one that can be dropped anywhere: its last drop
  only puts the handle on a list. The main thread behind `free_handles_on` frees the list, or
  `free_pending_handles` does, called next to a call that is made anyway.
  `Runtime::can_call_here` says whether the calling thread is one that can.

  ```rust
  use hao_runtime::{free_handles_on, MainThreadQueue, ObjectHandle, SharedObjectHandle};

  static QUEUE: MainThreadQueue = MainThreadQueue::new();

  /// The player for the game's code, and the same one for the overlay's thread, which may be
  /// the last to drop it.
  fn share(player: ObjectHandle) -> (SharedObjectHandle, SharedObjectHandle) {
      free_handles_on(&QUEUE);
      let player = SharedObjectHandle::from(player);
      (player.clone(), player)
  }
  ```
- `call_with_handles` passes handles in any argument position, mixed with integers, `float`s and
  `double`s, and returns nothing, an integer, a float, a copied `string` or a new handle. Each
  handle becomes its object inside managed code, so no address is held in between. On CoreCLR a
  helper is generated for each signature the first time it is called (`warm_handle_call` does it
  ahead of time, for calls from a raw detour) and an exception is `Error::Managed`. At most 16
  arguments (`MAX_HANDLE_CALL_ARGUMENTS`); more is `Error::TooManyArguments`.

  ```rust
  use hao_runtime::{
      HandleCallArgument, HandleCallResult, HandleCallResultKind, ObjectHandle, Result, Runtime,
  };

  /// Calls `static string Describe(Player player, int slot, Weapon weapon, double scale)` at
  /// `describe`.
  fn describe(
      runtime: &Runtime,
      describe: usize,
      player: &ObjectHandle,
      weapon: &ObjectHandle,
  ) -> Result<Option<String>> {
      let arguments = [
          HandleCallArgument::Handle(player),
          HandleCallArgument::Integer(2),
          HandleCallArgument::Handle(weapon),
          HandleCallArgument::Float64(1.5),
      ];
      // SAFETY: `describe` takes these four arguments and returns a string.
      let result =
          unsafe { runtime.call_with_handles(describe, &arguments, HandleCallResultKind::String) }?;
      Ok(match result {
          HandleCallResult::String(text) => text,
          _ => None,
      })
  }
  ```
- What a raw address would be read for can be done through the handle instead, with the object
  taken out of it where the collector cannot move it unseen. `ObjectHandle::read_object_field`
  reads a reference field (at an offset from `field_offset`) into a new handle and
  `write_object_field` stores one through the collector's write barrier;
  `read_object_field_checked` and `write_object_field_checked` do so at an offset that may be
  wrong, with memory that can't be read as an error;
  `enumerate_objects` walks an array, a `List<T>` or any other `IEnumerable` and roots each
  element; `is_same_object` is `Object.ReferenceEquals` on two handles.

  ```rust
  use hao_runtime::{ObjectHandle, Result, Runtime};

  /// Whether `item` is in the `List<Item> Items` field of the `Game.Inventory` behind
  /// `inventory`; if not, puts it in the inventory's `Item Spare` field.
  fn holds_or_spare(
      runtime: &Runtime,
      inventory: &ObjectHandle,
      item: &ObjectHandle,
  ) -> Result<bool> {
      let items = runtime.field_offset("Game", "Game.Inventory", "Items")?;
      let spare = runtime.field_offset("Game", "Game.Inventory", "Spare")?;
      // SAFETY: `inventory` is a `Game.Inventory`, the offsets are those of two of its
      // reference fields, and `item` is an `Item`, which `Spare` holds.
      unsafe {
          for held in inventory.read_object_field(items)?.enumerate_objects(4096)? {
              if held.is_same_object(item)? {
                  return Ok(true);
              }
          }
          inventory.write_object_field(spare, item)?;
      }
      Ok(false)
  }
  ```
- Where native code does need an address, the object has to be held in place for as long as the
  address is used. `ObjectHandle::pin` makes a pinning handle whose `address()` holds until it is
  dropped; CoreCLR only pins objects with no references in them that way (strings, arrays of
  primitives, boxed structs of primitives), and anything else is `Error::NotPinnable`.
  `ObjectHandle::with_pinned_address` holds *any* object, a class instance included, for the
  length of one closure.

  ```rust
  use hao_runtime::{ObjectHandle, Result, Runtime};

  /// Copies `pixels` into the `byte[]` behind `buffer`, then bumps the `int Version` field of
  /// the `Game.Texture` behind `texture`.
  fn upload(
      runtime: &Runtime,
      buffer: &ObjectHandle,
      texture: &ObjectHandle,
      pixels: &[u8],
  ) -> Result<()> {
      let version = runtime.field_offset("Game", "Game.Texture", "Version")?;
      let pinned = buffer.pin()?;
      // A `byte[]` on 64-bit CoreCLR: the first element is 16 bytes in.
      let first_element = (pinned.address() + 16) as *mut u8;
      // SAFETY: the array holds at least `pixels.len()` bytes and stays where it is while
      // `pinned` lives; the texture stays where it is while the closure runs.
      unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), first_element, pixels.len()) };
      texture.with_pinned_address(|address| unsafe {
          *((address + version) as *mut i32) += 1;
      })
  }
  ```
- `new_string_handle` makes a `System.String` from Rust text and roots it as it is made.
  `with_objects_held` runs several steps that go from handles to addresses and back while the
  collector moves none of the objects: on Mono from any thread, on CoreCLR in a raw detour only
  (anywhere else it is an error, and `with_pinned_address` is the way).

  ```rust
  use hao_runtime::{InvokeArg, MethodHandle, ObjectHandle, Result, Runtime};

  /// Calls `string Player.Greet(string name)` on Mono, where `greet` is its method handle.
  fn greet(
      runtime: &Runtime,
      greet: MethodHandle,
      player: &ObjectHandle,
      name: &str,
  ) -> Result<ObjectHandle> {
      let name = runtime.new_string_handle(name)?;
      runtime.with_objects_held(|| {
          let arguments = [InvokeArg::Object(name.target_address()?)];
          // SAFETY: `Greet` is a method of the player and takes one string; no address is used
          // outside this closure.
          unsafe {
              let greeting = runtime.invoke_method(greet, player.target_address()?, &arguments)?;
              ObjectHandle::from_object_address(runtime, greeting)
          }
      })?
  }
  ```
- `hook_method` (CoreCLR, x86-64) hooks a method that is *already compiled*, by name: it resolves
  `Ns.Type::Method`, compiles it, finds its native body and patches it to run a typed closure that
  gets the arguments (the instance first for instance methods) and an `Original` for calling the
  original code. The closure is checked against the method's real signature, and it is called
  through a managed detour, like a P/Invoke: it can allocate, call back into managed code and resolve
  bindings while other threads collect garbage, with its object arguments pinned. An exception from
  the original goes on to the managed caller. `hook_method_raw` installs one with nothing managed in
  between, for code that does none of that. This complements the pre-load IL
  rewrite (`rewrite`, the `hook_managed` example), which edits a method before it is ever compiled.

  ```rust
  use hao_runtime::{MethodHook, Original, Result, Runtime};

  /// The hook stays until `MethodHook::remove` is called on the value returned.
  fn quarter_damage(runtime: &Runtime) -> Result<MethodHook> {
      runtime.hook_method(
          "Game", "Game.Player", "TakeDamage",
          |health: i32, amount: i32, original: Original<_, i32>| original.call((health, amount / 4)),
      )
  }
  ```
  The runtime recompiles a method that is called often, which would replace the code a hook is in.
  While a method is hooked its recompilation is refused, so the hook keeps running (.NET 8 or newer,
  by hooking the JIT). Callers the method was inlined into still don't run it. A runtime you start
  yourself can also be told not to recompile anything, with `CoreClrOptions::tiered_compilation`:

  ```rust,no_run
  use hao_runtime::{CoreClrOptions, Runtime};

  fn main() -> hao_runtime::Result<()> {
      let runtime = Runtime::coreclr_with(&CoreClrOptions {
          tiered_compilation: Some(false),
          ..Default::default()
      })?;
      runtime.load_assembly("MyLib.dll")
  }
  ```
- `call_with_handles_keeping_exception` is `call_with_handles` for a caller that wants the
  exception itself: what the method threw comes back as a `CaughtException`, a handle to the
  thrown object with its type name and message. On CoreCLR and Mono it passes up to 16 handles,
  integers, `float`s and `double`s in any order. A struct by value is not one of its arguments;
  on Mono `invoke_method_keeping_exception` passes those. The handle can be thrown again: native
  code patched over a method calls the original this way, and when that threw it jumps to
  `rethrow_entry` with the handle, and the method's caller catches the original's exception,
  with the stack trace it was thrown with.

  ```rust
  use hao_runtime::{
      HandleCallArgument, HandleCallOutcome, HandleCallResultKind, Result, Runtime,
  };

  /// Calls the compiled `static void Save(long slot, double progress)` at `save`. The address to
  /// jump to and its argument when it threw, with the state the caller entered with restored.
  fn save_or_rethrow(runtime: &Runtime, save: usize, slot: u64) -> Result<Option<(usize, isize)>> {
      let arguments = [HandleCallArgument::Integer(slot), HandleCallArgument::Float64(0.5)];
      let outcome = unsafe {
          runtime.call_with_handles_keeping_exception(save, &arguments, HandleCallResultKind::Nothing)
      }?;
      match outcome {
          HandleCallOutcome::Returned(_) => Ok(None),
          HandleCallOutcome::Threw(caught) => {
              println!("{}: {}", caught.type_name, caught.message);
              Ok(Some((runtime.rethrow_entry()?, caught.into_rethrow_argument())))
          }
      }
  }
  ```
  The `caught_exception` module docs show the whole detour and what it has to keep to. For a hook
  whose library restores the entry state and jumps to an address the hook returns,
  `CaughtException::rethrow_on_resume` gives that address (x86-64; `prepare_rethrow` at install
  time makes sure it can):

  ```rust
  use hao_runtime::{CaughtException, Result, Runtime};

  fn on_install(runtime: &Runtime) -> Result<()> {
      runtime.prepare_rethrow()
  }

  /// Where the hook resumes so that the method's caller catches `caught`.
  fn resume_at(caught: CaughtException) -> Result<usize> {
      caught.rethrow_on_resume()
  }
  ```
- `jit::resolve_jit_body` finds a method's compiled code behind the runtime's stubs, and stops
  there even when another component has patched a jump over the code's first bytes.
  `jit::is_jit_compiled_code` is the check it stops by:

  ```rust
  use hao_runtime::{jit, Runtime};

  fn is_patched(runtime: &Runtime) -> Result<bool, Box<dyn std::error::Error>> {
      let heal = runtime.method_pointer("Game", "Game.Player", "Heal")? as usize;
      unsafe {
          let code = jit::resolve_jit_body(heal)?;
          Ok(jit::is_jit_compiled_code(code) && jit::stub_target(code).is_some())
      }
  }
  ```
- `Runtime::call_managed` calls a method without the caller choosing between the call functions
  above: it looks at the arguments, the result, the runtime and the calling thread. On Mono, where an
  exception from a direct call ends the process, it is always caught, and a method that is given by
  name too has its arguments checked and converted:

  ```rust
  use hao_runtime::{
      CallTarget, HandleCallArgument, HandleCallResult, HandleCallResultKind, ManagedMethodName,
      ObjectHandle, Result, Runtime,
  };

  /// `void Game.Player.Give(Item item, float weight)`.
  fn give(runtime: &Runtime, player: &ObjectHandle, item: &ObjectHandle) -> Result<()> {
      let name = ManagedMethodName::new("Game", "Game.Player", "Give");
      let address = runtime.method_pointer("Game", "Game.Player", "Give")? as usize;
      let target = CallTarget::Method { name: &name, address };
      let arguments = [
          HandleCallArgument::Handle(player),
          HandleCallArgument::Handle(item),
          HandleCallArgument::Float32(1.5),
      ];
      // SAFETY: the method takes these and returns nothing.
      match unsafe { runtime.call_managed(target, &arguments, HandleCallResultKind::Nothing) }? {
          HandleCallResult::Nothing => Ok(()),
          other => unreachable!("asked for nothing, got {other:?}"),
      }
  }
  ```
- A hook made with a library of your own calls the hooked method through an `OriginalCall`. It is
  prepared when the hook is installed, which is also when a method that can't be called from a hook
  is refused, and it hands back what the method threw as a `CaughtException`:

  ```rust
  use hao_runtime::{
      HookedType, ManagedMethodName, ObjectHandle, OriginalArgument, OriginalCall, OriginalOutcome,
      Result, Runtime,
  };
  use native::{Type, Value};

  /// Before `void Game.Player.Heal(int amount)` is hooked.
  fn prepare(runtime: &Runtime) -> Result<OriginalCall> {
      let heal = ManagedMethodName::new("Game", "Game.Player", "Heal");
      let parameters = [HookedType::Object, HookedType::Value(Type::I32)];
      OriginalCall::prepare(runtime, &parameters, &HookedType::Value(Type::Void), Some(&heal))
  }

  /// In the hook, whose way to the method's own code is `original`.
  fn heal_twice_as_much(
      heal: &OriginalCall,
      original: usize,
      player: &ObjectHandle,
      amount: i32,
  ) -> Result<OriginalOutcome> {
      let arguments = [
          OriginalArgument::Object(player),
          OriginalArgument::Value(Value::I32(amount * 2)),
      ];
      // SAFETY: `original` runs `Heal`, which takes these.
      unsafe { heal.call(original, &arguments) }
  }
  ```

  On Mono the runtime's own invoke makes the calls no helper can (a struct by value, more than 16
  arguments), and enters the hook again for them. So each hook on the method starts by asking
  whether to go straight on to the code beneath it: `OriginalCall::let_through` tells the entry the
  hook's own call makes, and `OriginalCall::is_on_its_way_to` one that a hook further down is
  making:

  ```rust
  use hao_runtime::OriginalCall;

  /// `own` is the hook's `OriginalCall`, if it has one, and `hooked` the address it is on.
  fn goes_straight_on(own: Option<&OriginalCall>, hooked: usize) -> bool {
      own.is_some_and(OriginalCall::let_through) || OriginalCall::is_on_its_way_to(hooked)
  }
  ```
- `Runtime::keep_compiled_code` keeps such a hook in use on .NET. Tiered compilation replaces the code
  of a method that is called often, and a hook at an address is left behind in the old code; while the
  returned `KeptCode` lives, the method keeps the code it has (x86-64, .NET 8 or newer; `hook_method`
  does this by itself):

  ```rust
  use hao_runtime::{jit, KeptCode, Runtime};

  /// The address to hook `Game.Player::Heal` at, and what keeps it in use.
  fn code_to_hook(runtime: &Runtime) -> Result<(usize, KeptCode), Box<dyn std::error::Error>> {
      let entry = runtime.method_pointer("Game", "Game.Player", "Heal")? as usize;
      // SAFETY: a method's entry point.
      let code = || unsafe { jit::resolve_jit_body(entry) };
      let kept = runtime.keep_compiled_code(code()?)?;
      Ok((code()?, kept))
  }
  ```
- `Runtime::managed_detour` makes what such a hook jumps to. A method that jumps straight to native
  code hides its callers' references from the collector: a collection during the hook leaves them
  dangling. This detour is a managed method with the hooked one's own signature, asked of the
  runtime, and calls a closure outside managed code, which may allocate, call managed code and wait
  (CoreCLR, x86-64; not a generic method or one of a generic type). It says what happens next: the
  original runs, with the arguments as the closure left them, or the caller gets a value, an object
  or an exception.

  ```rust,no_run
  use std::{ffi::c_void, ptr::NonNull};

  use hao_runtime::{hook::CallOutcome, OriginalArgument, Runtime};
  use native::Value;

  /// Halves what `static int TakeDamage(int health, int amount)`, with its code at `code`, takes.
  fn halve_damage(
      runtime: &Runtime,
      code: NonNull<c_void>,
  ) -> Result<hooking::Hook<'static>, Box<dyn std::error::Error>> {
      let detour = runtime.managed_detour(code.as_ptr() as usize, |call| {
          if let Value::I32(amount) = call.argument(1) {
              let half = OriginalArgument::Value(Value::I32(amount / 2));
              call.set_argument(1, &half).expect("the argument is an int");
          }
          CallOutcome::Resume
      })?;
      // SAFETY: the detour was made for the method with that code.
      unsafe {
          let mut hook = hooking::Hook::create(code, detour.entry())?;
          detour.set_original(hook.original_function());
          hook.apply_hook()?;
          Ok(hook)
      }
  }
  ```

- `Runtime::native_signature` is how such a method is called: the
  [`native::Signature`](https://docs.rs/native) of its compiled code, with structs by value laid out
  as this runtime laid them out. It takes an address, so no assembly file is read and overloads don't
  matter. `Runtime::returned_ref_type` is what a method returning a `ref` points to:

  ```rust,ignore
  let teleport = runtime.method_pointer("Game", "Game.Player", "Teleport")? as usize;
  let signature = runtime.native_signature(teleport)?; // (Pointer, {F32, F32, F32}, I32) -> Void
  ```
- `memory` reads and writes fields by address, with an address that leads nowhere as an error.
  `read_at` and `write_at` take the type at compile time, `read_value_at` and `write_value_at` a
  [`native::Type`](https://docs.rs/native) and `Value` picked at run time:

  ```rust
  use hao_runtime::{memory, ObjectHandle, Result};
  use native::{Type, Value};

  /// The field of type `ty` at `offset` in `object`.
  fn field(object: &ObjectHandle, offset: usize, ty: &Type) -> Result<Value> {
      // SAFETY: the object stays at `address` for the read; the field is of type `ty`.
      object.with_pinned_address(|address| unsafe { memory::read_value_at(ty, address + offset) })?
  }
  ```
- On CoreCLR, `Binding::call*` and `invoke` pick how to enter managed code from the calling
  thread's GC mode (the `gc_mode` module). A Rust thread, a `hook_method` callback and a native
  function the runtime reaches through a P/Invoke (which is what a `rewrite::patch_call` import is)
  are all in preemptive mode: calls go through `[UnmanagedCallersOnly]` helpers that make the GC
  transition. Only a raw detour (`hook_method_raw`, or any inline hook on compiled managed code)
  runs in cooperative mode; it says so with `gc_mode::CooperativeScope`, and calls made inside the
  scope enter the method directly. Lookups can't run inside a raw detour, so resolve the bindings
  it uses beforehand, and warm the call helpers:

  ```rust
  use hao_runtime::{Binding, Result, Runtime};

  fn prepare_for_a_raw_detour(runtime: &Runtime, bindings: &[&Binding]) -> Result<()> {
      runtime.resolve_all(bindings)?;
      runtime.warm_try_call()
  }
  ```
  Code inside a `CooperativeScope` that calls back out to something that expects the usual mode
  wraps that part in `gc_mode::PreemptiveScope`.
- A host thread at rest does not hold up a collection, on either runtime, and a call into managed
  code counts as managed code for its length (on Mono each call route makes that switch itself,
  since a method's code pointer makes none). The one place a host has to speak up is native code
  that managed code entered without a transition (a raw detour, an internal call): before it
  waits on a lock, a channel or another thread, it wraps the wait in `in_gc_safe_region`, or a
  collection started meanwhile waits for it for good. Anywhere else the call just runs the
  closure. The `gc_safe_region` module docs describe the model.

  ```rust
  use std::sync::mpsc::Receiver;
  use hao_runtime::{Result, Runtime};

  fn next_job(runtime: &Runtime, jobs: &Receiver<u32>) -> Result<Option<u32>> {
      runtime.in_gc_safe_region(|| jobs.recv().ok())
  }
  ```
- `bindings!` declares `Binding` statics by registry type instead of by strings, and
  `set_runtime` / `runtime()` keep the one runtime those bindings call into:

  ```rust
  use hao_runtime::{Result, Runtime};

  #[derive(hao::TypeRegistry, Clone, Copy)]
  #[registry(namespace = "Game", assembly = "Game")]
  pub enum GameType {
      Node,
      Log,
      Graphics,
  }

  hao_runtime::bindings! {
      NODE_GET_NAME:  GameType::Node, "get_Name" 0;
      // Print(string), not Print(params object[]).
      PRINT:          GameType::Log,  "Print" 1 ("System.String");
      // Blit(Texture, RenderTexture), by its whole parameter list.
      BLIT:           GameType::Graphics, "Blit" ("Game.Texture", "Game.RenderTexture");
  }

  /// The address of the `StringName` that is `node`'s name.
  fn node_name(node: usize) -> Result<u64> {
      let runtime: &Runtime = hao_runtime::runtime()?;
      NODE_GET_NAME.call1(runtime, node as u64)
  }
  ```
- `dispatch::MainThreadQueue` carries closures from any thread to an engine's main thread, which
  runs them once per frame. It depends on neither backend (it builds with
  `default-features = false`):

  ```rust
  use hao_runtime::{DispatchError, MainThreadQueue};

  static QUEUE: MainThreadQueue = MainThreadQueue::new();

  /// On the main thread at start-up.
  fn on_start_up() {
      QUEUE.set_main_thread();
  }

  /// From the engine's per-frame callback.
  fn on_frame() {
      QUEUE.pump();
  }

  /// From any other thread.
  fn frame_count_from_a_worker(frame_count: fn() -> u64) -> Result<u64, DispatchError> {
      QUEUE.call(frame_count)
  }
  ```
  A `call` on the main thread runs inline; one made before the main thread is known, before
  anything pumps the queue, or after `shut_down` returns a `DispatchError` instead of waiting
  forever. A thread that learns the main thread's id records it with
  `QUEUE.set_main_thread_id(thread)`, and `QUEUE.mark_pump_installed()` says that the per-frame
  callback is registered; after both, calls are taken before the first pump. A pump that sits in a
  method the game never calls holds every closure for good; `on_stall` reports that:

  ```rust
  use std::time::Duration;
  use hao_runtime::MainThreadQueue;

  fn watch(queue: &MainThreadQueue) {
      queue.on_stall(Duration::from_secs(5), |stall| {
          eprintln!("is the pump's method ever called? {stall:?}");
      });
  }
  ```
- `load_assembly_bytes` loads an assembly from memory, and `load_module` (the `hao` feature, on
  with `coreclr`) loads a [`hao`](../../core/hao) `Module` you built or edited without writing a file.
- CoreCLR is configured in memory: nothing is written to disk, and no `.runtimeconfig.json` is
  needed.
- `Runtime::mono_attach` attaches to a Mono runtime already running in the process, for a mod
  loaded into a Unity Mono game (point `MonoOptions.library` at the game's own Mono, or leave it
  unset to find a loaded Mono by its usual names, passing over one that isn't running). It never
  loads a Mono itself, so it fails when none is running, and also while the game is still starting
  it: a mod loaded before that can call it in a loop until it succeeds. Loading assemblies and
  calling methods then work as usual. For a CoreCLR game,
  `attach::on_clr_init` captures the game's host as it starts (or once it has started) and
  `ClrHost::attach_detected` builds a `Runtime` on it, reading the game's .NET version off the
  loaded runtime (`ClrHost::attach(major)` when you'd rather say it).
- Only one runtime of each kind can run per process, so `Runtime::coreclr()` and
  `Runtime::mono()` return the existing instance when called again.
- On Mono, threads have to be attached before running managed code. `attach_thread` does this,
  and generated bindings call it for you.
- On CoreCLR on Linux, a thread Rust started needs a larger signal stack than Rust's 8 KiB, or a
  null reference in managed code ends the process instead of throwing. Calls through a `Runtime`
  install one, and `attach_thread` does it for a thread that only calls transmuted pointers.
- Overloads can be picked by parameter types, not only by count, on both backends:
  `find_method_from_loaded_sig` (or `Binding::with_params`) matches the full parameter list, by
  full name (`System.Int32`) or C# keyword (`int`).
- A lookup that finds nothing is remembered until the runtime loads another assembly, so a
  `Binding` for a method a game doesn't have costs one lookup, not one per call.
- `rewrite::intercept_assembly` serves a rewritten copy of an assembly as the runtime opens it
  (Linux, x86-64). A bare file name matches every file of that name, each rewritten from its own
  bytes; a path matches that one file.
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
| [`binding`](https://docs.rs/hao-runtime/latest/hao_runtime/binding/index.html) | `Binding`: a method found by name once and called through typed `call*` methods; declared with [`bindings!`](https://docs.rs/hao-runtime/latest/hao_runtime/macro.bindings.html) |
| [`object_handle`](https://docs.rs/hao-runtime/latest/hao_runtime/object_handle/index.html) | `ObjectHandle`: object and string results that come back rooted; `SharedObjectHandle`: one handle with several owners |
| [`managed_method`](https://docs.rs/hao-runtime/latest/hao_runtime/managed_method/index.html) | `call_managed`: a call by the route its arguments, the thread and the runtime need |
| [`original_call`](https://docs.rs/hao-runtime/latest/hao_runtime/original_call/index.html) | `OriginalCall`: calling a hooked method from inside its hook |
| [`invoke`](https://docs.rs/hao-runtime/latest/hao_runtime/invoke/index.html) | reflective calls on Mono, structs by value included |
| [`handle_call`](https://docs.rs/hao-runtime/latest/hao_runtime/handle_call/index.html) | `call_with_handles`: calls with handles, integers and floats in any argument order |
| [`caught_exception`](https://docs.rs/hao-runtime/latest/hao_runtime/caught_exception/index.html) | calls that keep what the method threw as an object, and throwing it again from a detour |
| [`dispatch`](https://docs.rs/hao-runtime/latest/hao_runtime/dispatch/index.html) | a main-thread work queue for game mods (no backend needed) |
| [`memory`](https://docs.rs/hao-runtime/latest/hao_runtime/memory/index.html) | guarded reads and writes of object fields by address |
| [`gc_mode`](https://docs.rs/hao-runtime/latest/hao_runtime/gc_mode/index.html) | which GC mode the calling thread is in, and how calls pick their route from it |
| [`gc_safe_region`](https://docs.rs/hao-runtime/latest/hao_runtime/gc_safe_region/index.html) | the thread states of both runtimes, and `in_gc_safe_region` for waits in native code that managed code entered |
| [`hook`](https://docs.rs/hao-runtime/latest/hao_runtime/hook/index.html) | by-name typed hooking of already-compiled methods (CoreCLR, x86-64) |
| [`attach`](https://docs.rs/hao-runtime/latest/hao_runtime/attach/index.html) | attach to a game's already-running CoreCLR from a native mod |
| [`rewrite`](https://docs.rs/hao-runtime/latest/hao_runtime/rewrite/index.html) | rewrite an assembly's IL with hao before the runtime JITs it |
| [`jit`](https://docs.rs/hao-runtime/latest/hao_runtime/jit/index.html) | call JIT'd methods, resolve precode and recognise compiled code |
| [`bindings`](https://docs.rs/hao-runtime/latest/hao_runtime/bindings/index.html) | support for `bind!` from [`hao-runtime-macros`](../hao-runtime-macros) |
| [`profiler`](https://docs.rs/hao-runtime/latest/hao_runtime/profiler/index.html) | a minimal CoreCLR profiler |
| [`console`](https://docs.rs/hao-runtime/latest/hao_runtime/console/index.html) | a console for an injected mod's logs |

| Feature | Default | |
| --- | --- | --- |
| `coreclr` | yes | the CoreCLR backend |
| `mono` | | the Mono backend |
| `hao` | (with `coreclr`) | `Runtime::load_module` for modules built or edited with hao |
| `reflect` | | facet reflection roots, as in [hao](../../core/hao#reflection) |

With no backend feature the crate still builds: `dispatch`, `memory` and the error types
are there, and a `Runtime` can't be made.

## Backend support

An operation a backend lacks returns `Error::UnsupportedOnBackend`, naming the backend and the
operation.

| | CoreCLR | Mono |
| --- | --- | --- |
| `load_assembly`, `load_assembly_bytes`, `load_module` | yes | yes |
| `function_pointer` | `[UnmanagedCallersOnly]` static methods | any static method, through a thunk with a trailing exception argument |
| `method_pointer`, `method_pointer_from_loaded`, `corlib_method_pointer` | yes | yes |
| `find_method_from_loaded`, `_typed`, `_sig`; `Binding`, `bindings!` | yes | yes |
| `call` | yes, straight to the pointer; does not catch an exception | yes, a direct call, which does not catch an exception |
| `invoke`, `invoke_float`, `Binding::call*` | yes, routed by GC mode | yes, a direct call, which does not catch an exception |
| `try_call_integers`, `try_call_f64`, `try_call_void_f32`, `try_call_void_f64` | yes, routed by GC mode; an exception is an error in a raw detour too | a direct call, which does not catch an exception |
| `ObjectHandle` | yes | yes |
| `call_returning_handle`, `call_returning_string` | yes | yes, a direct call, which does not catch an exception |
| `call_on_handle`, `call_on_handle_returning_handle`, `call_on_handle_returning_string` | yes | yes, a direct call, which does not catch an exception |
| `ObjectHandle::from_object_address`, `target_address`, `try_clone` | yes, through managed code (`GCHandle`) | yes (`mono_gchandle_new`, `mono_gchandle_get_target`) |
| `SharedObjectHandle`, `free_handles_on`, `free_pending_handles` | yes | yes |
| `can_call_here` | `false` in a raw detour before `warm_try_call` has run | always `true` |
| `ObjectHandle::read_object_field`, `write_object_field` | yes, inside managed code; the store is a managed reference store | yes, on the attached thread; the store is `mono_gc_wbarrier_set_field`, unsupported on a Mono that does not export it |
| `ObjectHandle::read_object_field_checked`, `write_object_field_checked` | yes | yes |
| `ObjectHandle::enumerate_objects`, `is_same_object` | yes, inside managed code; an exception from the walk is an error | yes, on the attached thread |
| `ObjectHandle::pin` | `GCHandleType.Pinned`: strings, arrays of primitives and other objects without references; `Error::NotPinnable` for the rest | any object (`mono_gchandle_new`, pinned) |
| `ObjectHandle::with_pinned_address` | any object, held by a pinned local of a managed method while the closure runs | any object, under a pinning handle |
| `call_managed` | yes, up to 16 arguments of any kind; from a raw detour, for a shape not warmed before, up to 6 integers and objects (and a last float for a `void` method) | yes, up to 16 arguments of any kind (64 for a method given by name); an exception is an error |
| `keep_compiled_code` | yes, on x86-64 | nothing to keep: a method is compiled once |
| `native_signature`, `returned_ref_type` | x86-64; not for a generic method or one of a generic type | yes, unless the signature names a type parameter |
| `OriginalCall` | up to 16 integers, floats and objects, and 16-byte structs of integers (`decimal`) | also any struct by value, returned or passed, and up to 64 arguments, for a method given by name |
| `call_with_handles` | yes, up to 16 arguments of any kind; an exception is an error | handles and integers only, up to 6, by a direct call which does not catch an exception; a `float` or `double` argument is unsupported |
| `call_with_handles_keeping_exception`, `warm_handle_call` | yes, up to 16 arguments of any kind; from a raw detour only for a shape warmed before | yes, up to 16 arguments of any kind |
| `rethrow_entry`, `prepare_rethrow`, `rethrow_on_resume` | yes; `warm_try_call` compiles it for a raw detour | yes |
| `new_managed_string`, `new_string_handle`, `read_managed_string` | yes | yes |
| `with_objects_held` | in a raw detour, until the next call into managed code; an error on any other thread | on any thread |
| `enumerate`, `warm_enumerate`, `type_names`, `method_names` | yes | yes |
| `Error::Managed` with type name and message | yes | yes |
| `hook_method`, `hook_method_raw`, `managed_detour` | x86-64 | no |
| `in_gc_safe_region` | a thread marked cooperative leaves managed code through a managed helper (needs `warm_try_call`); any other just runs the closure | a GC-unsafe thread enters a GC-safe region (`mono_threads_enter_gc_safe_region`); any other just runs the closure |
| `gc_mode`, `warm_try_call`, `suppress_gc`, `resume_gc`, `dotnet_major` | yes | no (`dotnet_major` is `None`) |
| `attach::on_clr_init`, `ClrHost` | x86-64 | no (`Runtime::mono_attach`) |
| `profiler` | yes | no |
| `method_handle`, `object_method`, `invoke_method`, `invoke_method_keeping_exception`, `unbox`, `new_object` | no | yes |
| `field_offset` | yes | yes |
| `attach_thread` | only for the signal stack of a thread that calls transmuted pointers | yes |
| `rewrite::patch_call` | yes | yes |
| `rewrite::intercept_assembly` | Linux x86-64, armed as the game's CoreCLR starts | not tested (`rewrite::arm` installs the same hooks) |

## Examples

```sh
cargo run -p hao-runtime --example generate_and_call
cargo run -p hao-runtime --example patch_in_memory
cargo run -p hao-runtime --example hook_managed
cargo run -p hao-runtime --example managed_detour
cargo run -p hao-runtime --example call_any_method
cargo run -p hao-runtime --example registry_emit
cargo run -p hao-runtime --features mono --example mono
cargo run -p hao-runtime --features mono --example mono_attach
```

- [`generate_and_call`](examples/generate_and_call.rs): builds a class with hao (arithmetic, a
  call into `System.Math`, and a loop built with the IL emitter), loads it and calls it.
- [`patch_in_memory`](examples/patch_in_memory.rs): reads an assembly, patches two methods' IL,
  and loads the patched copy next to the original to compare them.
- [`managed_detour`](examples/managed_detour.rs): hooks a compiled method at its address, with a
  callback that is told the method's types, collects garbage and calls the original
- [`hook_managed`](examples/hook_managed.rs): hooks managed methods with Rust functions that run
  before or after the original, by rewriting their IL to call a native function pointer.
- [`mono`](examples/mono.rs): the Mono backend, including a call that throws.
- [`call_any_method`](examples/call_any_method.rs): calls plain static methods (no
  `[UnmanagedCallersOnly]`) with `method_pointer`, including one whose IL was patched before
  loading.
- [`registry_emit`](examples/registry_emit.rs): builds method bodies from registry types, methods
  and fields that import themselves, then runs them.
- [`mono_attach`](examples/mono_attach.rs): attaches to a Mono runtime already running in the process
  and calls into it.
