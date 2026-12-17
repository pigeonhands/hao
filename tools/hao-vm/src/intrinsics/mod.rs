//! BCL calls the interpreter models directly instead of executing their
//! bodies: a BCL method has no IL in the loaded module. The default
//! implementation lives in [`default`].

pub(crate) mod default;
mod handler;

pub(crate) use default::{call, construct, exceptions, external_static, unmodeled_call};
pub use default::{Dictionary, HashSet, List, Queue, Stack};
pub use handler::Intrinsic;
