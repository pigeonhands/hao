//! Basic blocks and the ways they end.

use std::ops::Range;

use crate::dotnet::il::{FlowControl, Instruction, OpCode};

/// Index of a [`Block`] in a [`BlockGraph`](super::BlockGraph), which is also
/// its position in the layout. An id equal to the number of blocks marks "the
/// end of the method", the half-open end of a [`BlockRange`](super::BlockRange).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(pub usize);

impl BlockId {
    /// The id as an index into [`BlockGraph::blocks`](super::BlockGraph::blocks).
    pub fn index(self) -> usize {
        self.0
    }
}

/// How control leaves a block, read from its last instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[cfg_attr(feature = "reflect", repr(C))]
pub enum Terminator {
    /// The last instruction isn't a control transfer: control falls into the
    /// [`fall_through`](Block::fall_through) block.
    FallThrough,
    /// `br`: jumps to the one [`target`](Block::targets).
    Branch,
    /// `brtrue`, `beq`, ...: jumps to the one target or falls through.
    ConditionalBranch,
    /// `switch`: jumps to one of the targets (one per case, in case order) or
    /// falls through to the default.
    Switch,
    /// `leave`: exits a protected region or handler, running any `finally`
    /// handlers on the way, then jumps to the one target.
    Leave,
    /// `ret`.
    Return,
    /// `throw`.
    Throw,
    /// `rethrow`.
    Rethrow,
    /// `endfinally`: returns from a `finally` or `fault` handler.
    EndFinally,
    /// `endfilter`: returns a filter's verdict.
    EndFilter,
    /// `jmp`: leaves the method for another with the same arguments.
    Jmp,
}

impl Terminator {
    /// How an instruction ends a block, if it is the last one.
    pub fn of(instruction: &Instruction) -> Self {
        match instruction.opcode {
            OpCode::Br | OpCode::Br_S => Self::Branch,
            OpCode::Leave | OpCode::Leave_S => Self::Leave,
            OpCode::Switch => Self::Switch,
            OpCode::Ret => Self::Return,
            OpCode::Throw => Self::Throw,
            OpCode::Rethrow => Self::Rethrow,
            OpCode::Endfinally => Self::EndFinally,
            OpCode::Endfilter => Self::EndFilter,
            OpCode::Jmp => Self::Jmp,
            other => match other.flow_control() {
                FlowControl::CondBranch => Self::ConditionalBranch,
                FlowControl::Branch => Self::Branch,
                FlowControl::Return => Self::Return,
                FlowControl::Throw => Self::Throw,
                FlowControl::Next | FlowControl::Call | FlowControl::Break | FlowControl::Meta => {
                    Self::FallThrough
                }
            },
        }
    }

    /// Whether control can continue into the next block.
    pub fn can_fall_through(self) -> bool {
        matches!(
            self,
            Self::FallThrough | Self::ConditionalBranch | Self::Switch
        )
    }

    /// Whether the last instruction carries branch targets.
    pub fn has_targets(self) -> bool {
        matches!(
            self,
            Self::Branch | Self::ConditionalBranch | Self::Switch | Self::Leave
        )
    }

    /// Whether an instruction with this terminator ends a block (anything but
    /// [`FallThrough`](Self::FallThrough)).
    pub fn ends_block(self) -> bool {
        self != Self::FallThrough
    }
}

/// A basic block: a straight-line run of instructions entered only at the top.
///
/// The branch operand of the last instruction is not authoritative: the
/// block's [`targets`](Self::targets) are, and
/// [`BlockGraph::to_body`](super::BlockGraph::to_body) rewrites the operand
/// from them. Edges are changed through the graph
/// ([`set_targets`](super::BlockGraph::set_targets),
/// [`set_fall_through`](super::BlockGraph::set_fall_through),
/// [`redirect_edge`](super::BlockGraph::redirect_edge)), which keeps
/// predecessor lists current.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// The block's instructions. A branch, `switch` or `leave` that ends the
    /// block stays as the last instruction.
    pub instructions: Vec<Instruction>,
    pub(super) fall_through: Option<BlockId>,
    pub(super) targets: Vec<BlockId>,
    pub(super) original_range: Option<Range<usize>>,
}

impl Block {
    /// A block with no edges, to add with
    /// [`BlockGraph::push_block`](super::BlockGraph::push_block).
    pub fn new(instructions: Vec<Instruction>) -> Self {
        Self {
            instructions,
            fall_through: None,
            targets: Vec::new(),
            original_range: None,
        }
    }

    /// How control leaves the block.
    pub fn terminator(&self) -> Terminator {
        self.instructions
            .last()
            .map_or(Terminator::FallThrough, Terminator::of)
    }

    /// The block entered by falling off the end: the next block, the not-taken
    /// side of a conditional branch, or a `switch`'s default.
    pub fn fall_through(&self) -> Option<BlockId> {
        self.fall_through
    }

    /// The branch destinations of the last instruction: the taken side of a
    /// conditional branch, the target of a `br` or `leave`, or every case of a
    /// `switch` in case order (repeats included).
    pub fn targets(&self) -> &[BlockId] {
        &self.targets
    }

    /// Where the block's instructions were in the body it was built from
    /// ([`BlockGraph::from_body`](super::BlockGraph::from_body)); `None` for a
    /// block added later. This records provenance only and isn't updated when
    /// `instructions` change.
    pub fn original_range(&self) -> Option<Range<usize>> {
        self.original_range.clone()
    }
}
