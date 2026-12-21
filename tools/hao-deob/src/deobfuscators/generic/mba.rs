//! The `mba` leaf: the symbolic arithmetic/MBA normalizer.

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::blocks::Blocks;
use crate::engine::simplify_expr;

/// Arithmetic / mixed-boolean-arithmetic simplification: lift a block's
/// straight-line integer computation to a canonical linear form and re-emit the
/// minimal IL ([`simplify_expr::simplify`]).
#[derive(Default)]
pub struct Mba;

impl Deobfuscator for Mba {
    fn name(&self) -> &str {
        "mba"
    }

    fn deobfuscate_block(&self, blocks: &mut Blocks) -> bool {
        simplify_expr::simplify(blocks)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}
