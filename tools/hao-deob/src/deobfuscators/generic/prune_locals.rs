//! The `prune-locals` leaf: finalizing unreferenced-local + `nop` pruning.

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::blocks::Blocks;
use crate::engine::locals;

/// Drops unreferenced locals, renumbers the survivors, and removes stray `nop`s
/// ([`locals::prune_locals`]). A *finalizing* pass
/// ([`in_fixpoint`](Deobfuscator::in_fixpoint) is `false`): it runs once after the
/// value/control-flow fixpoint settles, so it sees the final set of live locals.
#[derive(Default)]
pub struct PruneLocals;

impl Deobfuscator for PruneLocals {
    fn name(&self) -> &str {
        "prune-locals"
    }

    fn deobfuscate_block(&self, blocks: &mut Blocks) -> bool {
        locals::prune_locals(blocks)
    }

    fn in_fixpoint(&self) -> bool {
        false
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}
