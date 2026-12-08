//! The [`dotnet_class!`](crate::dotnet_class) macro: declare a .NET class with
//! Rust-shaped signatures, instead of hand-building
//! [`MethodSig`](crate::dotnet::signature::MethodSig)s out of
//! [`TypeSig`](crate::dotnet::signature::TypeSig) vectors.
//!
//! # Grammar
//!
//! ```text
//! dotnet_class! { <&mut Module> =>
//!     static class "Ns".Name {        // abstract + sealed; all members static
//!         fn F(x: i32) -> i32 = body;
//!     }
//!     class "Ns".Name {               // instance type extending System.Object
//!         field tag: i32;             // instance field (default public)
//!         prop Health: i32;           // backing field + get_Health/set_Health + Property
//!         prop Name: string { get; }  // read-only (getter only)
//!         ctor(start: i32) = body;    // a constructor (this is arg 0)
//!         fn Bump(self, by: i32) -> () = body;  // instance method (self = this)
//!         fn Make() -> object = body;           // static method (no self)
//!         fn Heal(p: bind(Player)) -> () = body; // bound arg: p's .NET type +
//!                                                // fields resolve from the Rust type
//!     }
//! }
//! ```
//!
//! A plain `class` builds an instance [`TypeDef`](crate::dotnet::entries::TypeDef)
//! extending `System.Object`. Each `prop` generates a private backing field, a
//! `get_`/`set_` accessor pair (read-only with `{ get; }`) whose bodies are
//! emitted directly as `ldfld`/`stfld` IL, and a
//! [`Property`](crate::dotnet::entries::Property) row. When no `ctor` is
//! declared, a parameterless default constructor chaining to `object::.ctor` is
//! generated. A `static class` keeps the original static-only form.
//!
//! # `as` — generate a Rust binding type
//!
//! Naming the class with `as <RustName>` (and dropping the `<&mut Module> =>`
//! prefix) switches the macro to *item* form: instead of an expression returning
//! the `Entry`, it defines a `RustName` type bound to the .NET class (a
//! [`DotnetType`](crate::dotnet::bind::DotnetType) with its full name + field
//! names) plus two resolvers: `RustName::register(module)` *defines* the .NET
//! type (returns its `Entry`), and `RustName::bind(module)` *resolves an
//! existing* one as a [`TypeDefOrRef`](crate::dotnet::entries::TypeDefOrRef)
//! (e.g. in a loaded module). `as` only names the Rust side; the .NET binding
//! target (the dotted class name) is unchanged. The generated type is then
//! usable as a `bind(RustName)` argument, so no separate `#[derive(DotnetObject)]`
//! struct is needed:
//!
//! ```text
//! dotnet_class! { static class "Game".Logic as LogicRust { .. } }
//! let logic = LogicRust::register(&mut module)?;   // define the .NET type
//! let r = LogicRust::bind(&mut module)?;           // ...or resolve an existing one
//! ```
//!
//! # Bodies
//!
//! Method and ctor bodies are any expression yielding a
//! [`MethodBody`](crate::dotnet::il::MethodBody) (prebuilt bodies welcome), an
//! inline `managed { ... }` ([`managed_body!`](crate::managed_body)), or a
//! `chain { ... }` ([`callchain!`](crate::callchain)) — the latter two with the
//! method's own parameter list (and, for `managed`, the `-> ty` return type)
//! injected, so the body repeats neither `params(..)` nor `result:` and the
//! registered signature can never drift out of sync with the body. (Auto-property
//! accessors need no body: the macro emits their field access directly.)
//!
//! # Bound arguments
//!
//! A parameter may be `bind(T)`, where `T` is a Rust type implementing
//! [`DotnetType`](crate::dotnet::bind::DotnetType) (via
//! `#[derive(DotnetObject)]`). The macro resolves its .NET type for the signature
//! and forwards the module into the `managed { .. }` body, so the body can read
//! and write the argument's fields (`let h = p.Health; p.Health = h;`) or
//! `new` a bound object — see [`managed_body!`](crate::managed_body).
//!
//! The macro itself is a procedural macro in the `hao-macros` crate, re-exported
//! as [`crate::dotnet_class`].
