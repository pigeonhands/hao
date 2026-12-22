//! The `inline` leaf: pure-call result inlining.

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::blocks::Blocks;
use crate::engine::inline::{inline_calls, CachedPureMethods};

/// Pure-call inlining: replace a call whose arguments are statically known and
/// whose callee a resolver recognizes as pure with a load of the result
/// ([`inline_calls`]). Resolves calls as
/// [`PureMethodResolver`](crate::engine::inline::PureMethodResolver) does.
#[derive(Default)]
pub struct Inline {
    resolver: CachedPureMethods,
}

impl Deobfuscator for Inline {
    fn name(&self) -> &str {
        "inline"
    }

    fn deobfuscate_block(&self, blocks: &mut Blocks) -> bool {
        let versions = blocks.body_versions().cloned();
        let resolver = self.resolver.resolver(versions.as_deref());
        inline_calls(blocks, &resolver)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::EvaluatedCallees
    }
}
