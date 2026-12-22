//! Laying a block graph back out as a method body.

use std::borrow::Cow;

use super::{BlockGraph, BlockId, CfgError, RegionHandler, Terminator};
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
    /// The edges are trusted: a branch whose block has no target keeps the
    /// operand it had, and a block that runs off its end without a
    /// fall-through block continues into whatever is laid out next. After
    /// edits, [`try_to_body`](Self::try_to_body) checks for both.
    ///
    /// The body carries no debug information. Building a graph from a body and
    /// flattening it straight back gives the same instructions and handlers.
    pub fn to_body(&self) -> MethodBody {
        let runs = self
            .blocks
            .iter()
            .map(|block| Cow::Borrowed(block.instructions.as_slice()));
        let (instructions, exception_handlers) = self.flatten(&self.terminators(), runs);
        MethodBody {
            max_stack: self.max_stack,
            init_locals: self.init_locals,
            locals: self.locals.clone(),
            instructions,
            exception_handlers,
            debug: None,
        }
    }

    /// [`to_body`](Self::to_body) for a graph that is no longer needed: the
    /// instructions and locals move into the body instead of being cloned.
    ///
    /// ```
    /// use hao::dotnet::il::{cfg::BlockGraph, Emitter};
    ///
    /// let body = Emitter::build(|e| {
    ///     e.ldarg(0).ret();
    /// });
    /// let graph = BlockGraph::from_body(&body).unwrap();
    /// assert_eq!(graph.into_body().instructions, body.instructions);
    /// ```
    pub fn into_body(mut self) -> MethodBody {
        let terminators = self.terminators();
        let runs: Vec<Vec<Instruction>> = self
            .blocks
            .iter_mut()
            .map(|block| std::mem::take(&mut block.instructions))
            .collect();
        let (instructions, exception_handlers) =
            self.flatten(&terminators, runs.into_iter().map(Cow::Owned));
        MethodBody {
            max_stack: self.max_stack,
            init_locals: self.init_locals,
            locals: self.locals,
            instructions,
            exception_handlers,
            debug: None,
        }
    }

    /// [`to_body`](Self::to_body), after checking that every edge the
    /// flattened code needs is there:
    ///
    /// - a block ending in a branch or `leave` has exactly one target, and
    ///   every target of a branch, `leave` or `switch` is a block of the graph
    ///   ([`CfgError::MissingBranchTarget`]);
    /// - a block that can run off its last instruction (it ends in a plain
    ///   instruction, a conditional branch or a `switch`) has a fall-through
    ///   block ([`CfgError::MissingFallThrough`]).
    ///
    /// ```
    /// use hao::dotnet::il::{
    ///     cfg::{BlockGraph, CfgError},
    ///     Emitter, OpCode,
    /// };
    ///
    /// let body = Emitter::build(|e| {
    ///     let otherwise = e.label();
    ///     e.ldarg(0).branch(OpCode::Brfalse, otherwise);
    ///     e.ldc_i4(1).ret();
    ///     e.mark(otherwise);
    ///     e.ldc_i4(0).ret();
    /// });
    /// let mut graph = BlockGraph::from_body(&body).unwrap();
    /// assert_eq!(graph.try_to_body().unwrap().instructions, body.instructions);
    ///
    /// // The conditional branch loses its not-taken side.
    /// let entry = graph.entry();
    /// graph.set_fall_through(entry, None);
    /// assert_eq!(
    ///     graph.try_to_body(),
    ///     Err(CfgError::MissingFallThrough { block: 0 })
    /// );
    /// ```
    pub fn try_to_body(&self) -> Result<MethodBody, CfgError> {
        let block_count = self.blocks.len();
        let in_graph = |block: &BlockId| block.0 < block_count;
        for (id, block) in self.blocks.iter().enumerate() {
            let terminator = block.terminator();
            let targets_valid = match terminator {
                Terminator::Branch | Terminator::ConditionalBranch | Terminator::Leave => {
                    block.targets.len() == 1 && block.targets.iter().all(in_graph)
                }
                Terminator::Switch => block.targets.iter().all(in_graph),
                Terminator::FallThrough
                | Terminator::Return
                | Terminator::Throw
                | Terminator::Rethrow
                | Terminator::EndFinally
                | Terminator::EndFilter
                | Terminator::Jmp => true,
            };
            if !targets_valid {
                return Err(CfgError::MissingBranchTarget { block: id });
            }
            if terminator.can_fall_through() && !block.fall_through.as_ref().is_some_and(in_graph) {
                return Err(CfgError::MissingFallThrough { block: id });
            }
        }
        Ok(self.to_body())
    }

    /// How each block ends, read before its instructions are handed to
    /// [`flatten`](Self::flatten).
    fn terminators(&self) -> Vec<Terminator> {
        self.blocks.iter().map(|block| block.terminator()).collect()
    }

    /// The flattened instructions and exception handlers. `runs` yields each
    /// block's instructions in id order, and `terminators` says how each ends.
    fn flatten<'a>(
        &self,
        terminators: &[Terminator],
        runs: impl Iterator<Item = Cow<'a, [Instruction]>>,
    ) -> (Vec<Instruction>, Vec<ExceptionHandler>) {
        let block_count = self.blocks.len();
        let mut instructions: Vec<Instruction> = Vec::new();
        let mut block_start = vec![0usize; block_count];
        // (instruction position, block whose targets fill its operand)
        let mut operand_fixups: Vec<(usize, BlockId)> = Vec::new();
        // (instruction position, the synthesized `br`'s destination)
        let mut jump_fixups: Vec<(usize, BlockId)> = Vec::new();

        for (id, (block, run)) in self.blocks.iter().zip(runs).enumerate() {
            block_start[id] = instructions.len();
            match run {
                Cow::Borrowed(run) => instructions.extend_from_slice(run),
                Cow::Owned(mut run) => instructions.append(&mut run),
            }
            if terminators[id].has_targets() && !block.targets.is_empty() {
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
            instructions[position].operand = match terminators[block.0] {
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
        (instructions, exception_handlers)
    }
}
