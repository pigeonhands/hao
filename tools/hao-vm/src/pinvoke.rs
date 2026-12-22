//! The extern / P-Invoke hook: how a run resolves a `call` to a native method.
//!
//! A `[DllImport]`/`extern` method has no IL body — the real runtime forwards
//! the call into a native library. A static evaluator can't do that itself, and
//! shouldn't: linking and calling arbitrary native code from inside a sandbox is
//! exactly what the sandbox exists to prevent. So the VM hands the decision to an
//! embedder-supplied [`ExternHandler`] registered on the
//! [`Host`](crate::Host): it can return a canned value for the call, say it
//! can't model it, or refuse it outright. Loading the real library (behind the
//! embedder's own trust decision) is the handler's business, not the VM's.
//!
//! With no handler registered (the default), a native method is simply
//! unevaluable, exactly as before this hook existed.
//!
//! ```
//! use hao_vm::{ExternCall, ExternHandler, ExternOutcome, Value};
//!
//! // A handler that answers one known import with a constant and declines the rest.
//! struct Canned;
//! impl ExternHandler for Canned {
//!     fn call(&self, call: &ExternCall<'_>) -> ExternOutcome {
//!         match (call.library, call.entry_point) {
//!             ("kernel32.dll", "GetTickCount") => ExternOutcome::Value(Value::I32(42)),
//!             _ => ExternOutcome::Unknown,
//!         }
//!     }
//! }
//! ```

use hao::dotnet::signature::MethodSig;

use crate::value::Value;

/// A resolved P/Invoke call site, handed to an [`ExternHandler`].
#[derive(Debug)]
pub struct ExternCall<'a> {
    /// The native library the method is imported from — the `ModuleRef` name,
    /// e.g. `"kernel32.dll"` or `"libc"`.
    pub library: &'a str,
    /// The native entry point (`EntryPoint` / `import_name`), e.g. `"GetTickCount"`.
    pub entry_point: &'a str,
    /// The method's managed signature (return type, parameter types).
    pub signature: &'a MethodSig,
    /// The call arguments, already popped off the stack in call order (the
    /// receiver, for an instance import, first). An argument the VM couldn't fold
    /// is [`Value::Unknown`].
    ///
    /// A `ref` or `out` argument naming a local, an argument or a static
    /// field is a [`Value::ElemRef`] to a one-element cell holding the
    /// variable's value: read `cell.borrow()[index]`, write
    /// `cell.borrow_mut()[index]`, and the variable has what the cell holds
    /// once the handler returns. A struct local passed by reference is the
    /// struct's [`Value::Object`] itself.
    pub args: &'a [Value],
}

/// What an [`ExternHandler`] decides for a native call.
pub enum ExternOutcome {
    /// Use this concrete value as the call's result (ignored if the method
    /// returns `void`).
    Value(Value),
    /// The call can't be modeled: push `Unknown` for its result and continue, as
    /// for any other unmodeled call.
    Unknown,
    /// Refuse the call and abandon the evaluation (e.g. a side-effecting import
    /// that must not be faked).
    Bail,
}

/// An embedder's policy for calls to native (P/Invoke) methods. Register one on
/// the [`Host`](crate::Host) to let a run resolve `extern` calls — by returning
/// canned values, by actually invoking a native library the embedder chooses to
/// load, or by declining. The VM core never links or calls native code itself.
pub trait ExternHandler {
    /// Resolve one native call.
    fn call(&self, call: &ExternCall<'_>) -> ExternOutcome;
}
