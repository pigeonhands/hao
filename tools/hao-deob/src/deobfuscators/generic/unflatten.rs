//! The `unflatten` leaf: control-flow unflattening.

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::blocks::Blocks;
use crate::engine::control_flow;

/// Removes a flattening dispatcher and rewires each state transition into a direct
/// edge ([`control_flow::unflatten`]).
///
/// A block-scoped leaf: it runs inside the shared
/// [`Group`](crate::deobfuscators::group::Group) per-method fixpoint
/// alongside `inline`/`mba`/`cflow`/`cleanup`, so unflattening and those folds
/// mutually enable each other in one fixpoint (MBA-folding the dispatcher's state
/// updates exposes the transitions; unflattening exposes straight-line code the
/// folds then reduce). The engine owns the block graph, so it never rebuilds
/// [`Blocks`] itself.
pub struct Unflatten;

impl Deobfuscator for Unflatten {
    fn name(&self) -> &str {
        "unflatten"
    }

    fn deobfuscate_block(&self, blocks: &mut Blocks) -> bool {
        control_flow::unflatten(blocks)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}
