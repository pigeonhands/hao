//! Why a [`BlockGraph`](super::BlockGraph) couldn't be built or edited.

/// Why a method body couldn't be split into a [`BlockGraph`](super::BlockGraph),
/// or why a graph couldn't be edited or flattened.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CfgError {
    /// The body has no instructions, so there is no entry block.
    #[error("the body has no instructions")]
    EmptyBody,
    /// A branch or `switch` case targets an instruction index at or past the
    /// end of the body.
    #[error("branch at {instruction} targets {target}, past the end")]
    BranchOutOfRange {
        /// Index of the branching instruction.
        instruction: usize,
        /// The out-of-range target index.
        target: usize,
    },
    /// An exception handler boundary lies past the end of the body.
    #[error("exception handler label {label} is out of range")]
    HandlerLabelOutOfRange {
        /// The out-of-range instruction index.
        label: usize,
    },
    /// An exception handler's `try` or handler range is empty or inverted, or
    /// starts at the end of the body.
    #[error("exception handler {handler} has an empty range")]
    HandlerRangeEmpty {
        /// Index of the handler in the body's exception handler list.
        handler: usize,
    },
    /// A layout passed to [`reorder`](super::BlockGraph::reorder) isn't a
    /// permutation of the graph's blocks.
    #[error("the layout is not a permutation of the {block_count} blocks")]
    LayoutNotPermutation {
        /// How many blocks the graph has.
        block_count: usize,
    },
    /// A layout passed to [`reorder`](super::BlockGraph::reorder) doesn't keep
    /// the entry block first.
    #[error("the layout must keep the entry block first")]
    LayoutMovesEntry,
    /// A layout passed to [`reorder`](super::BlockGraph::reorder) splits the
    /// blocks of an exception region apart.
    #[error("the layout splits the blocks of exception region {region}")]
    LayoutSplitsRegion {
        /// Index of the region in [`exception_regions`](super::BlockGraph::exception_regions).
        region: usize,
    },
    /// A layout passed to [`reorder`](super::BlockGraph::reorder) keeps a
    /// region's blocks together but no longer starts its `try`, handler or
    /// filter with the block control enters it at.
    #[error("the layout moves the entry block of exception region {region}")]
    LayoutMovesRegionEntry {
        /// Index of the region in [`exception_regions`](super::BlockGraph::exception_regions).
        region: usize,
    },
    /// A block ends in a branch, `leave` or `switch` whose
    /// [`targets`](super::Block::targets) don't name a block for it to jump
    /// to: a branch or `leave` without exactly one target, or any target that
    /// isn't a block of the graph.
    #[error("block {block} ends in a branch without a valid target")]
    MissingBranchTarget {
        /// Index of the block.
        block: usize,
    },
    /// A block that can run off its last instruction has no
    /// [`fall_through`](super::Block::fall_through) block to continue in.
    #[error("block {block} can fall off its end but has no fall-through block")]
    MissingFallThrough {
        /// Index of the block.
        block: usize,
    },
    /// A region passed to [`push_region`](super::BlockGraph::push_region)
    /// names a block the graph doesn't have, or has an empty or inverted
    /// `try`, handler or filter range.
    #[error("the exception region's {part} blocks are not a range of the graph's blocks")]
    RegionRangeInvalid {
        /// Which range is wrong: `"try"`, `"handler"` or `"filter"`.
        part: &'static str,
    },
}
