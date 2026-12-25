//! `managed_body!` — a `MethodBody` of managed calls with typed locals and
//! imperative control flow, expanding to an `Emitter::build(..)`: a `syn`
//! parser plus `quote` codegen.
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
//! Layout: [`model`] (the parsed AST), [`parse`] (the `syn` grammar), [`walk`]
//! (traversal of the statement tree), [`typing`] (the lexical scope and the
//! type-directed opcode choices) and [`codegen`] (the `emit_*` builders that
//! [`codegen::expand`] composes). The type-token → `TypeSig` mapping is
//! [`crate::type_token`].

mod codegen;
mod imports;
mod model;
mod parse;
#[cfg(test)]
mod tests;
mod typing;
mod walk;

pub(crate) use codegen::{expand, expand_il_emit, group_method_ident};
pub(crate) use imports::{import_method, import_type_sig};
pub(crate) use model::{IlEmit, Import, ManagedBody};
// Reused by `dotnet_class!`'s class-level `import {}` (same grammar).
pub(crate) use parse::{parse_imports, path_to_expr};
