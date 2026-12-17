//! The interface the interpreter calls BCL methods through.

use crate::value::Value;

/// How an intrinsics handler answered a call.
#[derive(Debug)]
pub enum Intrinsic {
    /// Handled: the handler popped the arguments; the VM pushes this result.
    Value(Value),
    /// Handled, with its whole stack effect applied: a void method, or a
    /// handler that pushed its own result.
    Applied,
    /// Not modeled here, and the stack untouched: the call falls back to the
    /// unmodeled-call path (arguments consumed, an `Unknown` result).
    Unhandled,
    /// Modeled, but an argument it needs isn't known: the run is abandoned.
    Unevaluable,
}
