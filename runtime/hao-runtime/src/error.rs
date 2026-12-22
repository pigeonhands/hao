#[cfg(any(feature = "coreclr", feature = "mono"))]
use std::ffi::CString;

use thiserror::Error;

/// A result whose error is [`Error`](enum@Error).
pub type Result<T> = std::result::Result<T, Error>;

/// Encodes `value` as a nul-terminated C string for an FFI call, failing with
/// [`Error::Other`] if it contains an interior nul byte.
#[cfg(any(feature = "coreclr", feature = "mono"))]
pub(crate) fn cstring(value: &str) -> Result<CString> {
    CString::new(value).map_err(|_| Error::Other(format!("{value:?} contains a nul byte")))
}

#[derive(Error, Debug)]
/// What went wrong starting a runtime, loading assemblies or calling into them.
pub enum Error {
    /// A .NET install, framework, assembly, type or method wasn't found.
    #[error("could not find {0}")]
    NotFound(String),
    /// A runtime library (`libcoreclr`, Mono) or one of its exports couldn't be
    /// loaded; holds the library or export name and the loader's error.
    #[error("could not load {0}: {1}")]
    Library(String, native::Error),
    /// A CoreCLR hosting call returned a failure `HRESULT`.
    #[error("{function} failed with {code:#010x}")]
    Host {
        /// The CoreCLR hosting function that failed, e.g. `coreclr_initialize`.
        function: &'static str,
        /// The `HRESULT` it returned.
        code: u32,
    },
    /// Reading a file, e.g. an assembly, failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Managed code threw; holds the exception's `ToString()` where it could be read.
    #[error("managed exception: {0}")]
    Managed(String),
    /// An address-based memory access failed: a null pointer, or a stale/unmapped
    /// address caught by the readability probe (see [`crate::memory`]).
    #[error("{0}")]
    Memory(String),
    /// An operation that one backend supports but the active one does not, e.g.
    /// a CoreCLR-only call made on Mono. Callers can detect a capability gap by
    /// matching this variant and its `backend` field instead of substring-matching
    /// an [`Other`](Self::Other) message.
    #[error("{op} is not supported on the {backend:?} backend")]
    UnsupportedOnBackend {
        /// The backend that lacks the operation.
        backend: crate::Backend,
        /// A short, stable name for the operation that is unavailable.
        op: &'static str,
    },
    /// A raw native call was given more arguments than it can pass.
    #[error("{given} arguments given, but at most {max} can be passed")]
    TooManyArguments {
        /// How many arguments the call was given.
        given: usize,
        /// The most the call can pass.
        max: usize,
    },
    /// Anything else the runtime reported, e.g. a failed Mono call or an
    /// assembly hao couldn't read or write.
    #[error("{0}")]
    Other(String),
}

#[cfg(target_arch = "x86_64")]
impl From<crate::jit::JitError> for Error {
    fn from(error: crate::jit::JitError) -> Self {
        match error {
            crate::jit::JitError::TooManyArguments { given, max } => {
                Error::TooManyArguments { given, max }
            }
            crate::jit::JitError::NotAPrecode => Error::Other(error.to_string()),
        }
    }
}
