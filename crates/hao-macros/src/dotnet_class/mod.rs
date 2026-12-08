//! The `dotnet_class!` procedural macro: declare a .NET class and its members
//! with Rust-shaped signatures, expanding to a
//! `hao::error::Result<Entry<TypeDef>>` that adds the type to a `Module`.
//!
//! This is the implementation; the user-facing grammar and examples live on the
//! `hao::dotnet_class` re-export and in `hao::dotnet::class`. The macro accepts
//! one or more class blocks:
//!
//! - **`static class "Ns".Name { fn … }`** — an abstract+sealed class of static
//!   methods (the original, unchanged form), via `add_static_class` /
//!   `Method::public_static`.
//! - **`class "Ns".Name { … }`** — an instance type extending `System.Object`,
//!   whose members may be: `field N: ty [= const];` (instance field), `prop N:
//!   ty [{ get; [set;] }]` (a private backing field + `get_N`/`set_N` accessors +
//!   a `Property` row), `ctor(params) = body;` (a constructor; a parameterless
//!   default chaining to `object::.ctor` is generated when none is declared),
//!   and `fn N(self, …)` / `fn N(…)` (instance / static methods — a leading
//!   `self` sets `HAS_THIS`).
//!
//! ## Example
//!
//! ```ignore
//! // A method/ctor body is any `MethodBody` expression, or an inline
//! // `managed { .. }` (managed_body!) / `chain { .. }` (callchain!) whose params
//! // are taken from the signature; auto-property accessors need no body.
//! let point = hao::dotnet_class! { &mut module =>
//!     class "Geometry".Point {
//!         field label: string;                       // instance field
//!         prop X: i32;                               // get_X + set_X + a Property row
//!         prop Y: i32 { get; }                       // read-only
//!         ctor(x: i32) = new_point_body;             // else a default ctor is generated
//!         fn Offset(self, dx: i32) -> () = offset_body;  // instance method, prebuilt body
//!
//!         // A static method with an inline `managed { .. }` body — the `fn`
//!         // signature supplies `a`/`b` *and* the `-> i32` return type, so the
//!         // body omits both `params(..)` and `result: ..`:
//!         fn Sum(a: i32, b: i32) -> i32 = managed {
//!             body {
//!                 let s: i32 = a + b;
//!                 return s;
//!             }
//!         };
//!     }
//! }?;
//! ```
//!
//! ## Module layout
//!
//! - `parse` — the grammar: the parsed AST (`DotnetClass`, member kinds, the
//!   `TyTok` type-token mapping) and its `syn::Parse` impls.
//! - `codegen` — `expand`, which turns that AST into the emitted tokens.
//!
//! ## Expansion strategy
//!
//! Two-phase (so bodies see the caller's context): `chain`/prebuilt-`expr`
//! bodies are bound as `let`s in the caller's scope first — so `?` propagates
//! with the caller's error type — then every member is registered inside a
//! `move || -> Result<…>` closure. A `managed { .. }` body is built *during*
//! registration so it can name an earlier sibling method's `MemberToken`.
//!
//! `chain { .. }` / `managed { .. }` bodies forward into `hao::callchain!` /
//! `hao::managed_body!` through their `@from_class` entry, injecting the
//! method's own parameter list so the registered signature can't drift from the
//! body. Auto-property accessors need no body — their `ldfld`/`stfld` field
//! access is emitted directly (as `managed_body!` has no field forms).
//!
//! All emitted paths are absolute (`::hao::…`), so the macro has no `hao`
//! dependency; a crate invoking it needs a direct `hao` dependency.

mod codegen;
mod parse;

pub use codegen::expand;
pub use parse::DotnetClass;
