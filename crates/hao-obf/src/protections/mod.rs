//! The obfuscation passes.
//!
//! Each is a [`Protection`](crate::pipeline::Protection) that an
//! [`Obfuscator`](crate::Obfuscator) applies. They are independent and may be
//! enabled, configured or disabled individually; you can also add your own.

pub mod anti_debug;
pub mod anti_ildasm;
pub mod constants;
pub mod controlflow;
pub mod reference_proxy;
pub mod rename;
pub mod resources;
pub mod typescramble;
