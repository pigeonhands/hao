//! Calling managed methods, in each way there is.

pub mod call;
pub mod caught_exception;
pub(crate) mod float_argument_call;
pub mod handle_call;
pub mod invoke;
#[cfg(feature = "mono")]
pub(crate) mod invoked_method;
mod managed_call;
pub mod managed_method;
pub mod original_call;
