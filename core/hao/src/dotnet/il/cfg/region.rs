//! Exception regions expressed as block ranges.

use super::BlockId;
use crate::dotnet::entries::TypeDefOrRef;

/// A half-open run of block ids, `start..end`, in layout order. `end` may equal
/// the number of blocks: the region runs to the end of the method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockRange {
    /// The first block in the range.
    pub start: BlockId,
    /// The block after the range.
    pub end: BlockId,
}

impl BlockRange {
    /// Whether `block` lies in the range.
    pub fn contains(&self, block: BlockId) -> bool {
        self.start <= block && block < self.end
    }

    /// The blocks in the range, in order.
    pub fn iter(&self) -> impl Iterator<Item = BlockId> {
        (self.start.0..self.end.0).map(BlockId)
    }

    /// How many blocks the range covers.
    pub fn len(&self) -> usize {
        self.end.0.saturating_sub(self.start.0)
    }

    /// Whether the range covers no blocks.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What runs when an [`ExceptionRegion`]'s protected blocks are left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionHandler {
    /// `catch (T)`.
    Catch(TypeDefOrRef),
    /// `catch when (...)`: the filter's blocks run from `filter_start` up to
    /// the handler's first block.
    Filter {
        /// The filter's first block.
        filter_start: BlockId,
    },
    /// `finally`.
    Finally,
    /// `fault`.
    Fault,
}

/// A protected region and its handler, with every boundary a block reference.
/// The order of regions is the body's exception handler order (innermost first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionRegion {
    /// The kind of handler, with its catch type or filter.
    pub handler: RegionHandler,
    /// The protected (`try`) blocks.
    pub try_blocks: BlockRange,
    /// The handler's blocks (not including a filter's).
    pub handler_blocks: BlockRange,
}

impl ExceptionRegion {
    /// A filter's blocks: from its first block up to the handler's.
    pub fn filter_blocks(&self) -> Option<BlockRange> {
        match self.handler {
            RegionHandler::Filter { filter_start } => Some(BlockRange {
                start: filter_start,
                end: self.handler_blocks.start,
            }),
            RegionHandler::Catch(_) | RegionHandler::Finally | RegionHandler::Fault => None,
        }
    }
}

/// What the evaluation stack holds where an exception handler starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandlerEntryStack {
    /// The exception object, at a `catch` handler, a filter, or the handler a
    /// filter guards.
    Exception,
    /// Nothing, at a `finally` or `fault` handler.
    Empty,
}

/// A block the runtime enters directly (not by an edge) when an exception is
/// handled: see [`BlockGraph::handler_entries`](super::BlockGraph::handler_entries).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HandlerEntry {
    /// The handler's (or filter's) first block.
    pub block: BlockId,
    /// What the evaluation stack holds on entry.
    pub stack: HandlerEntryStack,
}
