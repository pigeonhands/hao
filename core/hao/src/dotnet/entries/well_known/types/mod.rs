//! The well-known type registries: one fieldless enum per .NET namespace listing
//! its well-known type names (plus one per type with nested types), each naming
//! its [`WellKnownNamespace`](super::WellKnownNamespace) variant. That enum, in
//! `namespaces.rs`, lists them and generates the [`WellKnown`](super::WellKnown)
//! aggregate that wraps them.

mod collections;
mod microsoft;
mod reflection;
mod runtime;
mod security;
mod system;
mod text_io;
mod threading;

pub use collections::*;
pub use microsoft::*;
pub use reflection::*;
pub use runtime::*;
pub use security::*;
pub use system::*;
pub use text_io::*;
pub use threading::*;
