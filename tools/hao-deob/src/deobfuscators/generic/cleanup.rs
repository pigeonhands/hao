//! The `cleanup` leaf: peephole cleanup of pass debris.

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::blocks::Blocks;
use crate::engine::cleanup;

/// Peephole cleanup: fold constant arithmetic, demote dead stores, drop
/// discarded pushes ([`cleanup::cleanup`]).
#[derive(Default)]
pub struct Cleanup;

impl Deobfuscator for Cleanup {
    fn name(&self) -> &str {
        "cleanup"
    }

    fn deobfuscate_block(&self, blocks: &mut Blocks) -> bool {
        cleanup::cleanup(blocks)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}
