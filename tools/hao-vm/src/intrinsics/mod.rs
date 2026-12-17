//! BCL calls the interpreter models directly instead of executing their
//! bodies: a BCL method has no IL in the loaded module. The default
//! implementation lives in [`default`].

pub(crate) mod default;

pub(crate) use default::{
    apply, construct, exceptions, external_static, recognize, recognize_ctor, unmodeled_call,
};
pub use default::{Dictionary, HashSet, List, Queue, Stack};
