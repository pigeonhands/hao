//! `managed_body!` — a `MethodBody` of straight-line managed calls with typed
//! locals and imperative control flow. Reproduces the former `macro_rules!`
//! expansion (an `Emitter::build(..)`), now as a `syn` parser + `quote` codegen.
//!
//! Re-exported from `hao` as `hao::managed_body!`; the generated code refers to
//! hao via absolute `::hao::…` paths (this crate can't depend on `hao`). A
//! fuller example of the DSL it accepts:
//!
//! ```text
//! // int Classify(int n, string label) {
//! //     int acc = 0;
//! //     int i = 0;
//! //     while (i < n) { acc += i; i += 1; }
//! //     if (acc > n) { result = acc; return; }
//! //     int len = get_length(label);
//! //     result = len;
//! //     return;
//! // }
//! let body = hao::managed_body! {
//!     methods { get_length: virtual &length_getter },
//!     params(n: i32, label: string),
//!     result: i32 = 0,                     // default returned if the body throws
//!     body {
//!         let acc: i32 = 0;
//!         let i:   i32 = 0;
//!         while i < n {
//!             acc += i;
//!             i += 1;
//!         }
//!         if acc > n {
//!             result = acc;
//!             return;
//!         }
//!         let len: i32 = get_length(label); // recv/virtual call into a typed local
//!         result = len;
//!         return;
//!     },
//! };
//! ```
//!
//! Layout: [`ty`] (the type-token → `TypeSig` mapping), [`model`] (the parsed
//! AST), [`parse`] (the `syn` grammar), [`codegen`] (the `emit_*` builders that
//! [`codegen::expand`] composes).

mod codegen;
mod imports;
mod model;
mod parse;
#[cfg(test)]
mod tests;
mod typing;
mod walk;

pub(crate) use codegen::{expand, group_method_ident};
pub(crate) use imports::{import_method, import_type_sig};
pub(crate) use model::{Import, ManagedBody};
// Reused by `dotnet_class!`'s class-level `import {}` (same grammar).
pub(crate) use parse::{parse_imports, path_to_expr};
