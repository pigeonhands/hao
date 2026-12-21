//! Splitting a method body into blocks.

use super::{Block, BlockGraph, BlockId, BlockRange, CfgError, ExceptionRegion, RegionHandler};
use crate::dotnet::il::{ExceptionHandler, HandlerKind, Instruction, MethodBody, Operand};

/// The instruction indices an instruction branches to.
fn branch_targets(instruction: &Instruction) -> &[crate::dotnet::il::Label] {
    match &instruction.operand {
        Operand::Target(target) => std::slice::from_ref(target),
        Operand::Switch(targets) => targets,
        _ => &[],
    }
}

impl BlockGraph {
    /// Splits `body` into basic blocks.
    ///
    /// A block starts at the first instruction, at every branch, `switch` and
    /// `leave` target, after every instruction that ends a block (see
    /// [`Terminator::ends_block`](super::Terminator::ends_block)), and at every
    /// `try`, handler and filter boundary, so each block lies in exactly one
    /// protected region or handler.
    ///
    /// Fails on an empty body, a branch past the end, or an exception handler
    /// whose range is out of bounds or empty.
    pub fn from_body(body: &MethodBody) -> Result<Self, CfgError> {
        let mut graph = Self::from_parts(&body.instructions, &body.exception_handlers)?;
        graph.locals = body.locals.clone();
        graph.init_locals = body.init_locals;
        graph.max_stack = body.max_stack;
        Ok(graph)
    }

    /// [`from_body`](Self::from_body) over bare instructions and handlers; the
    /// graph has no locals.
    pub(crate) fn from_parts(
        instructions: &[Instruction],
        handlers: &[ExceptionHandler],
    ) -> Result<Self, CfgError> {
        let len = instructions.len();
        if len == 0 {
            return Err(CfgError::EmptyBody);
        }

        let mut starts = vec![false; len + 1];
        starts[0] = true;
        for (index, instruction) in instructions.iter().enumerate() {
            for target in branch_targets(instruction) {
                if target.0 >= len {
                    return Err(CfgError::BranchOutOfRange {
                        instruction: index,
                        target: target.0,
                    });
                }
                starts[target.0] = true;
            }
            if super::Terminator::of(instruction).ends_block() {
                starts[index + 1] = true;
            }
        }
        for (handler_index, handler) in handlers.iter().enumerate() {
            let mut labels = vec![
                handler.try_start,
                handler.try_end,
                handler.handler_start,
                handler.handler_end,
            ];
            if let HandlerKind::Filter(filter_start) = handler.kind {
                labels.push(filter_start);
            }
            for label in labels {
                if label.0 > len {
                    return Err(CfgError::HandlerLabelOutOfRange { label: label.0 });
                }
                starts[label.0] = true;
            }
            let filter_in_range = match handler.kind {
                HandlerKind::Filter(filter_start) => filter_start.0 < len,
                HandlerKind::Catch(_) | HandlerKind::Finally | HandlerKind::Fault => true,
            };
            if handler.try_start >= handler.try_end
                || handler.handler_start >= handler.handler_end
                || !filter_in_range
            {
                return Err(CfgError::HandlerRangeEmpty {
                    handler: handler_index,
                });
            }
        }

        let mut block_of = vec![0usize; len];
        let mut ranges = Vec::new();
        let mut start = 0;
        for index in 1..=len {
            if starts[index] {
                block_of[start..index].fill(ranges.len());
                ranges.push(start..index);
                start = index;
            }
        }
        let block_count = ranges.len();
        let block_at = |index: usize| BlockId(block_of.get(index).copied().unwrap_or(block_count));

        let blocks = ranges
            .into_iter()
            .enumerate()
            .map(|(id, range)| {
                let last = &instructions[range.end - 1];
                let terminator = super::Terminator::of(last);
                let targets = if terminator.has_targets() {
                    branch_targets(last).iter().map(|t| block_at(t.0)).collect()
                } else {
                    Vec::new()
                };
                let fall_through =
                    (terminator.can_fall_through() && range.end < len).then_some(BlockId(id + 1));
                Block {
                    instructions: instructions[range.clone()].to_vec(),
                    fall_through,
                    targets,
                    original_range: Some(range),
                }
            })
            .collect();

        let regions = handlers
            .iter()
            .map(|handler| ExceptionRegion {
                handler: match &handler.kind {
                    HandlerKind::Catch(catch_type) => RegionHandler::Catch(catch_type.clone()),
                    HandlerKind::Filter(filter_start) => RegionHandler::Filter {
                        filter_start: block_at(filter_start.0),
                    },
                    HandlerKind::Finally => RegionHandler::Finally,
                    HandlerKind::Fault => RegionHandler::Fault,
                },
                try_blocks: BlockRange {
                    start: block_at(handler.try_start.0),
                    end: block_at(handler.try_end.0),
                },
                handler_blocks: BlockRange {
                    start: block_at(handler.handler_start.0),
                    end: block_at(handler.handler_end.0),
                },
            })
            .collect();

        let mut graph = Self {
            blocks,
            predecessors: Vec::new(),
            regions,
            locals: Vec::new(),
            init_locals: false,
            max_stack: 0,
        };
        graph.recompute_predecessors();
        Ok(graph)
    }
}
