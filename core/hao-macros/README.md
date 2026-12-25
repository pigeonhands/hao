# hao-macros

[![crates.io](https://img.shields.io/crates/v/hao-macros.svg)](https://crates.io/crates/hao-macros) [![docs.rs](https://img.shields.io/docsrs/hao-macros)](https://docs.rs/hao-macros) [![license](https://img.shields.io/crates/l/hao-macros.svg)](https://github.com/pigeonhands/hao)

The procedural macros for authoring .NET IL with [`hao`](../hao):
`managed_body!`, `dotnet_class!`, `callchain!` and `#[derive(DotnetObject)]`.
They are re-exported by `hao`, so use them as `hao::managed_body!`,
`hao::dotnet::bind::DotnetObject` etc. — you rarely depend on this crate
directly.

Each is a `syn`-parsed procedural macro, so a mistake in a body is reported at
the statement that has it.

## `managed_body!`

A `MethodBody` of managed calls with typed locals and imperative control flow —
`let`, integer and floating-point arithmetic, `if`/`while`/`loop`/`for`/`switch`
with `break`/`continue`, `try`/`catch`/`finally`, arrays, and a `raw` escape
hatch:

```rust
// int Sum(int n) { int sum = 0; for (int i = 0; i < n; i++) sum += i; return sum; }
let body = hao::managed_body! {
    params(n: i32),
    result: i32,
    body {
        let sum: i32 = 0;
        let i: i32 = 0;
        while i < n {
            sum += i;
            i += 1;
        }
        return sum;            // sugar for `result = sum; return;`
    },
};
```

Whatever a `let` can be initialized with can also be assigned to a local, a
field, a static field or an array element, discarded, or returned:

```rust,ignore
obj.Total = sum(xs);          // field <- call
Holder::Count = xs[i];        // static field <- array element
xs[i] = next();               // array element <- call
_ = new Session();            // run the constructor, drop the object
return a + b;                 // return an operation
```

The exceptions are the forms that need the type a `let` declares: `array(n)`,
`len(xs)` (use `xs.Length` elsewhere) and `new(<rust value>)`. Storing into an
`[object]` array boxes a value type for you, except the result of a call or a
field, whose type the macro can't see: bind that to a typed local first.

Arithmetic works on `f32`/`f64` locals with the same operators — float literals
load as the right `ldc.r4`/`ldc.r8` constant, so no `raw` escape is needed:

```rust
// double Scale(double x) { double y = x * 1.5; return y + 0.5; }
let body = hao::managed_body! {
    params(x: f64),
    result: f64,
    body {
        let y: f64 = x * 1.5;
        let z: f64 = y + 0.5;
        return z;
    },
};
```

With a `module:` in scope (or inside a `dotnet_class!` method), bodies can also
emit metadata-token forms — static fields, references, boxing, casts and the
reflection-marshal shape:

```rust
use hao::prelude::*;

fn marshal(module: &mut Module, holder_ty: TypeDefOrRef) -> hao::error::Result<MethodBody> {
    // object[] Marshal(int a, string b) {
    //     Holder::Count = a;                 // stsfld
    //     object x = b as! object;           // castclass
    //     return b is string ? boxed_params() : null;
    // }
    let body = hao::managed_body! {
        module: &mut *module,
        types { Holder: class(holder_ty) },
        params(a: i32, b: string),
        result: [object],
        body {
            Holder::Count = a;                 // static field write (ldsfld/stsfld)
            if b is string {                   // isinst
                let args: [object] = boxed_params();   // object[] of boxed params
                return args;
            }
            let o: object = b as! object;      // castclass (`as` unboxes)
            return null;                       // ldnull
        },
    };
    body
}
```

Also available (all needing a `module:`): `&obj.Field` (ldflda), `*T`/`&T` local
types (see below), `let a: [T] = array(n);` (newarr), `box x` arguments, `typeof(T)`, and
`init_array(arr, Type::Field)` for array-initializer decrypt stubs. The type in
a cast, an `is`, a `typeof` or an `array(n)` may be a constructed one
(`[[i32]]`, `List<i32>`), and `Type::Field` on an imported BCL type reads one
of hao's well-known static fields (`String::Empty`).

`*p` reads and `*p = v;` writes through a `*T` or `&T` local, and `x as T`
between two numeric types converts (`conv.*`). Neither needs a `module:`.
Pointer arithmetic counts bytes, as in IL:

```rust
// static void WriteLength(byte* start, nint offset, int length)
let body = hao::managed_body! {
    params(start: *u8, offset: nint, length: i32),
    result: (),
    body {
        let field: *i64 = start + offset;
        *field = length as i64;
    },
};
assert!(!body.instructions.is_empty());
```

Every arithmetic operator has a compound form (`+=`, `-=`, `*=`, `/=`, `%=`,
`&=`, `|=`, `^=`, `<<=`, `>>=`). A comparison takes a local, a literal or `null`
on either side (`i < 5`, `o != null`). `if` and `while` conditions compose with
`&&`, `||`, `!` and parentheses, and lower to a short-circuit branch chain:

```rust
// if (a < b && !(c == d)) result = a;  else  result = b;
let body = hao::managed_body! {
    params(a: i32, b: i32, c: i32, d: i32),
    result: i32 = 0,
    body {
        if a < b && !(c == d) {
            result = a;
        } else {
            result = b;
        }
    },
};
```

Loops are left with `break;` and resumed with `continue;`. Exceptions are
handled with `try`: any number of `catch (Type)` clauses, tried in order, each
optionally binding the exception to a local, then an optional `finally`; or a
`try { .. } fault { .. }`, whose block runs only when an exception leaves the
`try`. `throw x;` throws the exception in a local, and a bare `throw;` inside a
`catch` rethrows the one being handled:

```rust
use hao::prelude::well_known::{ExceptionMethod, SystemType};
use hao::prelude::*;

fn attempts(module: &mut Module) -> hao::error::Result<MethodBody> {
    // int Attempts(int limit) {
    //     int attempts = 0;
    //     while (true) {
    //         try {
    //             if (attempts >= limit) break;
    //             throw new Exception("try again");
    //         } catch (Exception caught) {
    //         } finally { attempts += 1; }
    //     }
    //     return attempts;
    // }
    let body = hao::managed_body! {
        module: &mut *module,
        import {
            class SystemType::Exception { ExceptionMethod::NewMessage }
        }
        params(limit: i32),
        result: i32,
        body {
            let attempts: i32 = 0;
            loop {
                try {
                    if attempts >= limit {
                        break;                 // leaves the try: the finally runs
                    }
                    let failure: Exception = new Exception("try again");
                    throw failure;
                } catch (Exception) |caught| {
                    _ = caught;
                } finally {
                    attempts += 1;
                }
            }
            return attempts;
        },
    }?;
    Ok(body)
}
```

`return`, `break` and `continue` may leave a `try` or `catch` block (its
`finally` still runs); leaving a `finally` or `fault` block is a compile error.

Parameters are used in place (`ldarg`/`starg`), locals are scoped to their
block, and a local may reuse the name of an imported type or method.

## `dotnet_class!`

Declare a class with Rust-shaped signatures. A `static class` holds static
methods; a plain `class` builds an instance type (extending `System.Object`)
with fields, auto-properties and constructors. Bodies are any `MethodBody`
expression, an inline `managed { .. }`, or a `chain { .. }`:

```rust
use hao::prelude::*;

fn declare(
    module: &mut Module,
    add_body: MethodBody,
    ctor_body: MethodBody,
    translate_body: MethodBody,
) -> hao::error::Result<[Entry<TypeDef>; 2]> {
    let class = hao::dotnet_class! { &mut *module =>
        static class "App".MathUtil {
            fn Add(a: i32, b: i32) -> i32 = add_body;   // any MethodBody expression
        }
    }?;

    let point = hao::dotnet_class! { &mut *module =>
        class "App".Point {
            field tag: i32;                 // instance field
            prop X: i32;                    // backing field + get_X/set_X + Property
            prop Name: string { get; }      // read-only property
            ctor(x: i32) = ctor_body;       // a constructor (this is arg 0)
            fn Translate(self, dx: i32) -> () = translate_body;  // instance method
        }
    }?;
    Ok([class.into(), point.into()])
}
```

Each `prop` emits a private backing field, `get_`/`set_` accessors (field
access emitted directly as IL) and a `Property` row; with no `ctor` declared, a
default constructor chaining to `object::.ctor` is generated.

## `callchain!`

A `MethodBody` for an `[UnmanagedCallersOnly]` entry point that runs a chain of
native `calli`s in one cooperative-GC scope (used by `hao-runtime`):

```rust
use hao::dotnet::il::callchain::ChainImports;
use hao::dotnet::il::MethodBody;

#[repr(C)]
struct NameResult {
    name: i64,
}

fn parent_name(imports: &ChainImports, parent_ptr: usize, name_ptr: usize) -> MethodBody {
    let body = hao::callchain! {
        imports: &imports,
        methods { get_parent: parent_ptr, get_name: name_ptr },
        params(node: i64, result_ptr: nint),
        errors { err_no_parent = 1 },
        chain {
            let parent = get_parent(node) else err_no_parent;
            let name = get_name(parent);
        },
        returns result_ptr: NameResult { name: name },
    };
    body
}
```

## `#[derive(DotnetObject)]`

Bind a Rust struct to a named .NET class — it describes the value as a
`hao::dotnet::bind::DotnetInstance` (type full-name + field values), which a
consumer (e.g. the `hao-vm` interpreter) resolves against a loaded `Module` and
materializes into its own object model:

```rust
use hao::dotnet::bind::DotnetObject;

#[derive(DotnetObject)]
#[dotnet(name = "Game.Player")]      // optional; defaults to the struct name
struct Player {
    #[dotnet(rename = "Health")]     // optional; defaults to the field name
    health: i32,
    name: String,
}

let instance = Player { health: 100, name: "hero".into() }.dotnet_object();
assert_eq!(instance.type_name, "Game.Player");
```

See `hao::dotnet::bind` for the trait and value model, and the `hao-vm`
`object_input` example for the full round-trip against a module.

The derive also emits `hao::dotnet::bind::DotnetType` (the type-level
`DOTNET_NAME` + `DOTNET_FIELDS`), which is what lets the IL macros below resolve
a bound type from the Rust type alone.

## Bound arguments in the IL macros

Given a module, `managed_body!` and `dotnet_class!` can take a `bind(T)` argument
(for `T: DotnetType`), resolve its .NET type automatically, and read, write or
`new` its fields — no hand-written `types { .. }` or `raw` `ldfld`:

```rust
use hao::dotnet::bind::DotnetObject;
use hao::prelude::*;

#[derive(DotnetObject)]
#[dotnet(name = "Game.Player")]
struct Player {
    #[dotnet(rename = "Health")]
    health: i32,
}

fn declare(module: &mut Module) -> hao::error::Result<(Entry<TypeDef>, MethodBody)> {
    // dotnet_class! supplies the module; the param type + fields resolve themselves.
    let heals = hao::dotnet_class! { &mut *module =>
        static class "App".Heals {
            fn Heal(p: bind(Player)) -> () = managed {
                body {
                    let h: i32 = p.Health;   // ldfld Game.Player::Health
                    let h2: i32 = h + 10;
                    p.Health = h2;           // stfld Game.Player::Health
                    return;
                }
            };
        }
    }?;

    // standalone managed_body! takes an explicit `module:` and can `new` one:
    let make = hao::managed_body! {
        module: &mut *module,
        params(),
        result: object,
        body {
            let p: bind(Player) = new(Player { health: 100 });  // newobj + stfld
            return p;
        },
    }?;
    Ok((heals.into(), make))
}
```

With a module in scope the expansion is `hao::error::Result<MethodBody>` (the
types/fields are resolved fallibly); without one it stays an infallible
`MethodBody` and `bind`/field/`new` are a compile error. `new`
handles constant, flat objects; nested objects and arrays are not supported.

Rather than hand-writing the `#[derive(DotnetObject)]` struct, `dotnet_class!`
can generate it: name the class `as <RustName>` (and drop the `<module> =>`
prefix) and it defines `RustName` (a `DotnetType` bound to the .NET class) plus
`RustName::register(module)` (define the type) and `RustName::bind(module)`
(resolve an existing one as a `TypeDefOrRef`). `as` only renames the Rust side —
the .NET target is unchanged — so `bind(RustName)` works with no separate derive:

```rust
use hao::prelude::*;

hao::dotnet_class! { class "Game".Player as PlayerRust { field Health: i32; } }

fn define(module: &mut Module) -> hao::error::Result<()> {
    let player = PlayerRust::register(module)?;   // define the .NET type
    let r = PlayerRust::bind(module)?;            // ...or resolve an existing one
    Ok(())
}
```

To work with a type that already exists (loaded, or defined elsewhere), prefix
the class with `bind`: members are signature-only (no body), the type is
*resolved* not added, and a `bind class … as RustName` makes a resolve-only
binding whose declared methods become handle resolvers:

```rust
use hao::prelude::*;

hao::dotnet_class! { bind class "Game".Player as PlayerRust {
    field Health: i32;
    fn Bump(by: i32) -> ();
} }

fn bump(module: &mut Module) -> hao::error::Result<Entry<Method>> {
    // bind(PlayerRust) reads its fields; PlayerRust::bind(..) resolves the type.
    PlayerRust::Bump(module) // handle to the existing method
}
```

## Using the macros

Because a procedural macro emits absolute paths, the generated code refers to
hao as `::hao::…`, so a crate that invokes these macros normally has a direct
`hao` dependency. A crate that reaches hao another way (through a re-export, or
under another name) says where with `crate = <path>`. The function-like macros
take it as a leading argument:

```rust,ignore
let body = my_sdk::hao::managed_body! {
    crate = ::my_sdk::hao,
    params(n: i32),
    result: i32,
    body { return n; },
};
```

The derives take it in the item's `#[registry(..)]` attribute (`#[dotnet(..)]`
for `DotnetObject`):

```rust,ignore
#[derive(my_sdk::hao::TypeRegistry, Clone, Copy)]
#[registry(crate = ::my_sdk::hao, namespace = "Game", assembly = "Game")]
enum GameType {
    Player,
}
```

## How it works

Each function-like macro is a `syn` parser plus a `quote!` code generator that
emits `Emitter`-based `MethodBody`-building code. `callchain/`, `managed_body/`
and `dotnet_class/` hold one macro each (the parser builds a small AST; the
codegen is split into focused `emit_*` functions), and `dotnet_object.rs` is the
`#[derive(DotnetObject)]` derive. A `dotnet_class!` `managed { .. }` / `chain
{ .. }` body forwards into `managed_body!` / `callchain!` with the method's
params and return type injected, so the body states neither twice.
