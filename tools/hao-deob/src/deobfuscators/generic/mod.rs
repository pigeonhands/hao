//! The protector-agnostic *leaf* deobfuscators: one composable unit per reusable
//! engine algorithm ([`crate::engine`]). Block-scoped units implement
//! [`deobfuscate_block`](crate::deobfuscators::Deobfuscator::deobfuscate_block);
//! module-scoped units implement
//! [`deobfuscate`](crate::deobfuscators::Deobfuscator::deobfuscate). Each no-ops
//! when its target construct is absent, so any of them is safe to run on any
//! module — which is what lets the shared
//! [`generic_engine`](crate::deobfuscators::group::generic_engine) run them all.

mod cflow;
mod cleanup;
mod deadcode;
mod inline;
mod mba;
mod proxy_inline;
mod prune_locals;
mod string_decrypt;
mod unflatten;
mod unpack;
mod vm_devirt;

pub use cflow::Cflow;
pub use cleanup::Cleanup;
pub use deadcode::DeadCode;
pub use inline::Inline;
pub use mba::Mba;
pub use proxy_inline::ProxyInline;
pub use prune_locals::PruneLocals;
pub use string_decrypt::{StringDecrypt, StringDecryptTrusting};
pub use unflatten::Unflatten;
pub use unpack::{Unpack, UNREADABLE_PAYLOAD_EVENT};
pub use vm_devirt::VmDevirt;
