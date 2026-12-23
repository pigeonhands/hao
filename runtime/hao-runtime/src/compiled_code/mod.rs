//! What the runtime compiled a method to, and how that code is called.

pub mod jit;
#[cfg(target_arch = "x86_64")]
pub(crate) mod jit_code_header;
#[cfg(any(feature = "coreclr", feature = "mono"))]
pub mod native_signature;
