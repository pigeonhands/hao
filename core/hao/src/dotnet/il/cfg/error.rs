//! Why a [`BlockGraph`](super::BlockGraph) couldn't be built or edited.

/// Why a method body couldn't be split into a [`BlockGraph`](super::BlockGraph),
/// or a layout couldn't be applied to one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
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
}
