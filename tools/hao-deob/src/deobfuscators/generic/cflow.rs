//! The `cflow` leaf: control-flow simplification.

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::blocks::Blocks;
use crate::engine::cflow;

/// Control-flow simplification — resolve statically-known branches and drop the
/// blocks that strands ([`cflow::simplify`]).
#[derive(Default)]
pub struct Cflow;

impl Deobfuscator for Cflow {
    fn name(&self) -> &str {
        "cflow"
    }

    fn deobfuscate_block(&self, blocks: &mut Blocks) -> bool {
        cflow::simplify(blocks)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}
