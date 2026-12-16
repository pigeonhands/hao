//! The `inline` leaf: pure-call result inlining.

use crate::deobfuscators::Deobfuscator;
use crate::engine::blocks::Blocks;
use crate::engine::inline::{inline_calls, PureMethodResolver};

/// Pure-call inlining: replace a call whose arguments are statically known and
/// whose callee a resolver recognizes as pure with a load of the result
/// ([`inline_calls`]). Uses the default [`PureMethodResolver`].
#[derive(Default)]
pub struct Inline {
    resolver: PureMethodResolver,
}

impl Deobfuscator for Inline {
    fn name(&self) -> &str {
        "inline"
    }

    fn deobfuscate_block(&self, blocks: &mut Blocks) -> bool {
        inline_calls(blocks, &self.resolver)
    }
}
