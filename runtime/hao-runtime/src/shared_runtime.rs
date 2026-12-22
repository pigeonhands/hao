//! The one [`Runtime`] a process's bindings call into.
//!
//! A mod attaches to its game's runtime once and then calls it from many
//! places: wrappers over [`Binding`](crate::Binding)s, per-frame callbacks,
//! code on other threads. [`set_runtime`] stores the attached runtime and
//! [`runtime`] hands it back, so those places needn't thread it through.

use std::sync::OnceLock;

use crate::{Error, Result, Runtime};

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

/// Stores `runtime` for [`runtime()`] to return. The first runtime stored
/// stays: a process has one managed runtime, and code may already hold
/// what `runtime()` gave it.
///
/// # Errors
/// Gives `runtime` back if one is already stored.
///
/// ```no_run
/// fn main() -> Result<(), hao_runtime::Error> {
///     fn attached() -> hao_runtime::Runtime { unimplemented!() }
///     let runtime: hao_runtime::Runtime = attached();
///     if hao_runtime::set_runtime(runtime).is_err() {
///         // Another part of the mod stored one first.
///     }
///     let runtime = hao_runtime::runtime()?;
///     let _ = runtime;
///     Ok(())
/// }
/// ```
pub fn set_runtime(runtime: Runtime) -> std::result::Result<(), Runtime> {
    RUNTIME.set(runtime)
}

/// The runtime stored with [`set_runtime`].
///
/// # Errors
/// [`Error::NotFound`] until one is stored.
pub fn runtime() -> Result<&'static Runtime> {
    RUNTIME.get().ok_or_else(|| {
        Error::NotFound("a stored runtime: call hao_runtime::set_runtime first".into())
    })
}
