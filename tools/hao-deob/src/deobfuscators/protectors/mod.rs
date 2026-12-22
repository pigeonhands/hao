//! Per-protector deobfuscators.
//!
//! Each submodule implements the [`Deobfuscator`](crate::Deobfuscator) strategy
//! for one obfuscator, driving the protector-agnostic [`engine`](crate::engine)
//! passes. Add a new protector by adding a submodule here and registering it
//! with [`Pipeline::with`](crate::Pipeline::with).

pub mod recognisers;

pub mod agile_net;
pub mod babel;
pub mod confuserex;
pub mod haoobf;

pub use agile_net::AgileNet;
pub use babel::Babel;
pub use confuserex::ConfuserEx;
pub use haoobf::HaoObf;
pub use recognisers::MarkerProtector;
