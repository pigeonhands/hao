//! Laying a block graph back out as a method body.

use super::{BlockGraph, BlockId, RegionHandler, Terminator};
use crate::dotnet::il::{
    ExceptionHandler, HandlerKind, Instruction, Label, MethodBody, OpCode, Operand,
};

impl BlockGraph {
    /// Flattens the graph into a method body: blocks in id order, each branch,
    /// `switch` and `leave` operand rewritten from its block's
    /// [`targets`](super::Block::targets), and every exception handler boundary
    /// from its block range.
    ///
    /// A block whose [`fall_through`](super::Block::fall_through) isn't the
    /// next block gets a `br` to it appended. That `br` stays inside the
    /// block's region, so code that moves a fall-through edge across a region
    /// boundary must replace it with a `leave` itself.
    ///
    /// The body carries no debug information. Building a graph from a body and
    /// flattening it straight back gives the same instructions and handlers.
    pub fn to_body(&self) -> MethodBody {
        let block_count = self.blocks.len();
        let mut instructions: Vec<Instruction> = Vec::new();
        let mut block_start = vec![0usize; block_count];
        // (instruction position, block whose targets fill its operand)
        let mut operand_fixups: Vec<(usize, BlockId)> = Vec::new();
        // (instruction position, the synthesized `br`'s destination)
        let mut jump_fixups: Vec<(usize, BlockId)> = Vec::new();

        for (id, block) in self.blocks.iter().enumerate() {
            block_start[id] = instructions.len();
            instructions.extend(block.instructions.iter().cloned());
            if block.terminator().has_targets() && !block.targets.is_empty() {
                operand_fixups.push((instructions.len() - 1, BlockId(id)));
            }
            if let Some(next) = block.fall_through {
                if next.0 != id + 1 {
                    jump_fixups.push((instructions.len(), next));
                    instructions.push(Instruction::new(OpCode::Br, Operand::Target(Label(0))));
                }
            }
        }

        let total = instructions.len();
        let label_of = |block: BlockId| Label(block_start.get(block.0).copied().unwrap_or(total));
        for (position, block) in operand_fixups {
            let targets = &self.blocks[block.0].targets;
            instructions[position].operand = match self.blocks[block.0].terminator() {
                Terminator::Switch => {
                    Operand::Switch(targets.iter().map(|&t| label_of(t)).collect())
                }
                Terminator::Branch | Terminator::ConditionalBranch | Terminator::Leave => {
                    Operand::Target(label_of(targets[0]))
                }
                Terminator::FallThrough
                | Terminator::Return
                | Terminator::Throw
                | Terminator::Rethrow
                | Terminator::EndFinally
                | Terminator::EndFilter
                | Terminator::Jmp => unreachable!("only branches get operand fixups"),
            };
        }
        for (position, destination) in jump_fixups {
            instructions[position].operand = Operand::Target(label_of(destination));
        }

        let exception_handlers = self
            .regions
            .iter()
            .map(|region| ExceptionHandler {
                kind: match &region.handler {
                    RegionHandler::Catch(catch_type) => HandlerKind::Catch(catch_type.clone()),
                    RegionHandler::Filter { filter_start } => {
                        HandlerKind::Filter(label_of(*filter_start))
                    }
                    RegionHandler::Finally => HandlerKind::Finally,
                    RegionHandler::Fault => HandlerKind::Fault,
                },
                try_start: label_of(region.try_blocks.start),
                try_end: label_of(region.try_blocks.end),
                handler_start: label_of(region.handler_blocks.start),
                handler_end: label_of(region.handler_blocks.end),
            })
            .collect();

        MethodBody {
            max_stack: self.max_stack,
            init_locals: self.init_locals,
            locals: self.locals.clone(),
            instructions,
            exception_handlers,
            debug: None,
        }
    }
}
