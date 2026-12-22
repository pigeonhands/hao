//! Control-flow graphs of method bodies: basic blocks, their edges and the
//! exception regions over them.
//!
//! [`BlockGraph::from_body`] splits a [`MethodBody`](super::MethodBody) into [`Block`]s, each a
//! straight-line run of instructions ending in at most one control transfer
//! (its [`Terminator`]). Edges are block ids, not instruction indices: a
//! block's [`targets`](Block::targets) (the branch, `leave` or `switch`
//! destinations) and its [`fall_through`](Block::fall_through). Exception
//! handlers become [`ExceptionRegion`]s whose `try`, handler and filter
//! boundaries are [`BlockRange`]s.
//!
//! The graph can be edited — edges redirected, unreachable blocks removed,
//! blocks appended or laid out in another order, exception regions removed or
//! added — and [`BlockGraph::to_body`] flattens it back, recomputing every
//! branch operand and handler boundary from the edges. Built and flattened
//! without edits, a body comes back with the same instructions and handlers.
//! After edits, [`BlockGraph::try_to_body`] also checks that no block is left
//! without an edge it needs, and [`BlockGraph::into_body`] flattens a graph
//! that is done with, without cloning its instructions.
//!
//! ```
//! use hao::dotnet::il::{
//!     cfg::{BlockGraph, BlockId, Terminator},
//!     Emitter, OpCode,
//! };
//!
//! // if (arg0) return 1; return 0;
//! let body = Emitter::build(|e| {
//!     let otherwise = e.label();
//!     e.ldarg(0).branch(OpCode::Brfalse, otherwise);
//!     e.ldc_i4(1).ret();
//!     e.mark(otherwise);
//!     e.ldc_i4(0).ret();
//! });
//!
//! let graph = BlockGraph::from_body(&body).unwrap();
//! assert_eq!(graph.len(), 3);
//! let entry = graph.block(graph.entry());
//! assert_eq!(entry.terminator(), Terminator::ConditionalBranch);
//! assert_eq!(entry.targets(), [BlockId(2)]);
//! assert_eq!(entry.fall_through(), Some(BlockId(1)));
//! assert_eq!(graph.predecessors(BlockId(2)), [BlockId(0)]);
//!
//! assert_eq!(graph.to_body().instructions, body.instructions);
//! ```
//!
//! Edits keep the body valid. Here the entry always takes its branch, so the
//! `then` side becomes dead and is dropped:
//!
//! ```
//! use hao::dotnet::il::{cfg::BlockGraph, Emitter, Instruction, Label, OpCode, Operand};
//!
//! let body = Emitter::build(|e| {
//!     let otherwise = e.label();
//!     e.ldarg(0).branch(OpCode::Brfalse, otherwise);
//!     e.ldc_i4(1).ret();
//!     e.mark(otherwise);
//!     e.ldc_i4(0).ret();
//! });
//! let mut graph = BlockGraph::from_body(&body).unwrap();
//! let entry = graph.entry();
//! let otherwise = graph[entry].targets()[0];
//!
//! // `ldarg.0; brfalse otherwise` becomes `ldarg.0; pop; br otherwise`.
//! let code = &mut graph.block_mut(entry).instructions;
//! code[1] = Instruction::simple(OpCode::Pop);
//! code.push(Instruction::new(OpCode::Br, Operand::Target(Label(0))));
//! graph.set_targets(entry, vec![otherwise]);
//! graph.set_fall_through(entry, None);
//! assert!(graph.remove_unreachable());
//!
//! let flattened = graph.to_body();
//! let opcodes: Vec<String> = flattened.instructions.iter().map(|i| i.opcode.to_string()).collect();
//! assert_eq!(opcodes, ["ldarg.0", "pop", "br", "ldc.i4.0", "ret"]);
//! assert_eq!(flattened.instructions[2].operand, Operand::Target(Label(3)));
//! ```
//!
//! # Who uses it
//!
//! One model serves three kinds of client:
//!
//! - **Decompilation** reads the graph of a freshly loaded body: block
//!   instruction ranges in the source body ([`Block::original_range`]),
//!   successors in a fixed order (targets, then the fall-through, repeats
//!   kept), predecessors, and handler entry points. `jmp` ends a block with no
//!   successors. The C# decompiler builds on it.
//! - **Deobfuscation** rewrites control flow: owned, editable instructions per
//!   block, edges changed through [`set_targets`](BlockGraph::set_targets),
//!   [`set_fall_through`](BlockGraph::set_fall_through) and
//!   [`redirect_edge`](BlockGraph::redirect_edge) (which reports no change for
//!   a self-redirect, so fixpoints settle), predecessor lists kept current,
//!   [`remove_unreachable`](BlockGraph::remove_unreachable), which drops a
//!   region whose `try` is dead and moves the boundaries of the others to the
//!   next surviving block, [`handler_entries`](BlockGraph::handler_entries)
//!   with the stack shape at each, appended blocks
//!   ([`push_block`](BlockGraph::push_block)), and regions taken out or put in
//!   ([`remove_region`](BlockGraph::remove_region),
//!   [`push_region`](BlockGraph::push_region)).
//! - **Obfuscation** shuffles and rewrites blocks: [`reorder`](BlockGraph::reorder)
//!   permutes the layout (with `br`s added where fall-through edges are
//!   broken; the entry and each region's first block must stay first),
//!   [`Block::original_range`] maps blocks
//!   back to per-instruction analyses such as stack heights, and the public
//!   [`locals`](BlockGraph::locals) let a rewrite add locals before
//!   [`to_body`](BlockGraph::to_body).
//!
//! Method context (argument types, fixpoint bookkeeping) stays with the
//! client; the graph holds only what flattening back to a body needs.

mod block;
mod build;
mod edit;
mod edit_regions;
mod error;
mod linearize;
mod region;
#[cfg(test)]
mod tests;

use std::ops::{Index, IndexMut};

pub use block::{Block, BlockId, Terminator};
pub use error::CfgError;
pub use region::{BlockRange, ExceptionRegion, HandlerEntry, HandlerEntryStack, RegionHandler};

use crate::dotnet::signature::TypeSig;

/// A method body as basic blocks with explicit edges. See the
/// [module docs](self).
#[derive(Debug, Clone)]
pub struct BlockGraph {
    blocks: Vec<Block>,
    /// Per block, the blocks with an edge into it, sorted by id.
    predecessors: Vec<Vec<BlockId>>,
    regions: Vec<ExceptionRegion>,
    /// Local variable types, carried through to [`to_body`](Self::to_body).
    pub locals: Vec<TypeSig>,
    /// Whether locals start zeroed, carried through to [`to_body`](Self::to_body).
    pub init_locals: bool,
    /// The source body's `max_stack`, carried through to
    /// [`to_body`](Self::to_body) (writing recomputes it and keeps the larger).
    pub max_stack: u16,
}

impl BlockGraph {
    /// The entry block, where execution starts: always the first.
    pub fn entry(&self) -> BlockId {
        BlockId(0)
    }

    /// The blocks in layout order; a block's id is its index.
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// The block `id`.
    ///
    /// # Panics
    ///
    /// If `id` isn't a block of this graph.
    pub fn block(&self, id: BlockId) -> &Block {
        &self.blocks[id.0]
    }

    /// The block `id`, to edit its instructions. Edges are changed through the
    /// graph so predecessor lists stay current.
    ///
    /// # Panics
    ///
    /// If `id` isn't a block of this graph.
    pub fn block_mut(&mut self, id: BlockId) -> &mut Block {
        &mut self.blocks[id.0]
    }

    /// The ids of every block, in layout order.
    pub fn block_ids(&self) -> impl Iterator<Item = BlockId> {
        (0..self.blocks.len()).map(BlockId)
    }

    /// How many blocks there are.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether the graph has no blocks (never true for a graph built from a
    /// body).
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// The instructions of block `id`.
    pub fn instructions(&self, id: BlockId) -> &[crate::dotnet::il::Instruction] {
        &self.blocks[id.0].instructions
    }

    /// The blocks control can pass to from `id`: its targets in order, then its
    /// fall-through. A block can repeat (`switch` cases sharing a target, or a
    /// conditional branch to its own fall-through). Exception edges aren't
    /// included; see [`handler_entries`](Self::handler_entries).
    pub fn successors(&self, id: BlockId) -> impl Iterator<Item = BlockId> + '_ {
        let block = &self.blocks[id.0];
        block.targets.iter().copied().chain(block.fall_through)
    }

    /// The blocks with an edge into `id`, each once, sorted by id.
    pub fn predecessors(&self, id: BlockId) -> &[BlockId] {
        &self.predecessors[id.0]
    }

    /// The exception regions, in the body's handler order (innermost first).
    pub fn exception_regions(&self) -> &[ExceptionRegion] {
        &self.regions
    }

    /// The blocks the runtime enters directly when it handles an exception,
    /// with the stack shape at each: every `catch`, filter and filtered
    /// handler starts with the exception object; `finally` and `fault`
    /// handlers start empty. Listed per region in order, a filter before its
    /// handler.
    pub fn handler_entries(&self) -> Vec<HandlerEntry> {
        let mut entries = Vec::new();
        for region in &self.regions {
            let handler_stack = match region.handler {
                RegionHandler::Catch(_) => HandlerEntryStack::Exception,
                RegionHandler::Filter { filter_start } => {
                    entries.push(HandlerEntry {
                        block: filter_start,
                        stack: HandlerEntryStack::Exception,
                    });
                    HandlerEntryStack::Exception
                }
                RegionHandler::Finally | RegionHandler::Fault => HandlerEntryStack::Empty,
            };
            entries.push(HandlerEntry {
                block: region.handler_blocks.start,
                stack: handler_stack,
            });
        }
        entries
    }
}

impl Index<BlockId> for BlockGraph {
    type Output = Block;

    fn index(&self, id: BlockId) -> &Block {
        self.block(id)
    }
}

impl IndexMut<BlockId> for BlockGraph {
    fn index_mut(&mut self, id: BlockId) -> &mut Block {
        self.block_mut(id)
    }
}
