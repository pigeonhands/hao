//! Stage 2: basic blocks and the control flow graph, read off a
//! [`BlockGraph`].
//!
//! Blocks split at branch targets, after branches, returns and throws, and at
//! the start and end of every `try`, handler and filter, so each block lies in
//! exactly one protected region or handler. Exception edges aren't successors:
//! the structuring stage handles each handler as its own region.

use crate::dotnet::il::{
    cfg::{BlockGraph, BlockId},
    ExceptionHandler, Instruction,
};

/// A run of instructions with one entry and one exit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    /// First instruction index.
    pub start: usize,
    /// One past the last instruction index.
    pub end: usize,
    /// Successor blocks; a conditional branch lists its target first, then the
    /// fall-through.
    pub succs: Vec<usize>,
}

/// The blocks of a body, in IL order.
#[derive(Debug, Clone)]
pub(crate) struct Cfg {
    pub blocks: Vec<Block>,
    /// The block of each instruction.
    pub block_of: Vec<usize>,
}

impl Cfg {
    /// Splits `instructions` into blocks.
    pub fn build(
        instructions: &[Instruction],
        handlers: &[ExceptionHandler],
    ) -> Result<Self, String> {
        let graph = BlockGraph::from_parts(instructions, handlers).map_err(|e| e.to_string())?;
        let mut block_of = vec![0; instructions.len()];
        let blocks = graph
            .block_ids()
            .map(|id| {
                let range = graph[id]
                    .original_range()
                    .expect("a freshly built block has a source range");
                block_of[range.clone()].fill(id.index());
                Block {
                    start: range.start,
                    end: range.end,
                    succs: graph.successors(id).map(BlockId::index).collect(),
                }
            })
            .collect();
        Ok(Self { blocks, block_of })
    }

    /// The predecessors of every block.
    #[cfg(test)]
    pub fn preds(&self) -> Vec<Vec<usize>> {
        let mut preds = vec![Vec::new(); self.blocks.len()];
        for (b, block) in self.blocks.iter().enumerate() {
            for &s in &block.succs {
                if !preds[s].contains(&b) {
                    preds[s].push(b);
                }
            }
        }
        preds
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::il::{HandlerKind, Label, OpCode, Operand};

    fn br(op: OpCode, to: usize) -> Instruction {
        Instruction::new(op, Operand::Target(Label(to)))
    }

    #[test]
    fn splits_an_if_else() {
        // if (a) x = 1; else x = 2; return x;
        let code = [
            Instruction::ldarg(0),  // 0
            br(OpCode::Brfalse, 5), // 1
            Instruction::ldc_i4(1), // 2
            Instruction::stloc(0),  // 3
            br(OpCode::Br, 7),      // 4
            Instruction::ldc_i4(2), // 5
            Instruction::stloc(0),  // 6
            Instruction::ldloc(0),  // 7
            Instruction::ret(),     // 8
        ];
        let cfg = Cfg::build(&code, &[]).unwrap();
        let ranges: Vec<(usize, usize)> = cfg.blocks.iter().map(|b| (b.start, b.end)).collect();
        assert_eq!(ranges, [(0, 2), (2, 5), (5, 7), (7, 9)]);
        assert_eq!(cfg.blocks[0].succs, [2, 1]);
        assert_eq!(cfg.blocks[1].succs, [3]);
        assert_eq!(cfg.blocks[2].succs, [3]);
        assert!(cfg.blocks[3].succs.is_empty());
        assert_eq!(cfg.preds()[3], [1, 2]);
    }

    #[test]
    fn splits_at_handlers() {
        let code = [
            Instruction::simple(OpCode::Nop), // 0 try
            br(OpCode::Leave, 4),             // 1
            Instruction::simple(OpCode::Pop), // 2 catch
            br(OpCode::Leave, 4),             // 3
            Instruction::ret(),               // 4
        ];
        let handlers = [ExceptionHandler {
            kind: HandlerKind::Finally,
            try_start: Label(0),
            try_end: Label(2),
            handler_start: Label(2),
            handler_end: Label(4),
        }];
        let cfg = Cfg::build(&code, &handlers).unwrap();
        assert_eq!(cfg.blocks.len(), 3);
        assert_eq!(cfg.blocks[0].succs, [2]);
        assert!(Cfg::build(&[br(OpCode::Br, 9)], &[]).is_err());
    }
}
