use super::*;
use crate::dotnet::{
    entries::{Entry, TypeDefOrRef, TypeRef},
    il::{Emitter, ExceptionHandler, HandlerKind, Instruction, Label, MethodBody, OpCode, Operand},
    signature::TypeSig,
};

fn exception_type() -> TypeDefOrRef {
    TypeDefOrRef::TypeRef(Entry::new(TypeRef::default()))
}

fn br(opcode: OpCode, target: usize) -> Instruction {
    Instruction::new(opcode, Operand::Target(Label(target)))
}

fn body(instructions: Vec<Instruction>, exception_handlers: Vec<ExceptionHandler>) -> MethodBody {
    MethodBody {
        max_stack: 8,
        init_locals: true,
        locals: vec![TypeSig::INT32],
        instructions,
        exception_handlers,
        debug: None,
    }
}

#[track_caller]
fn assert_round_trips(source: &MethodBody) -> BlockGraph {
    let graph = BlockGraph::from_body(source).unwrap();
    let flattened = graph.to_body();
    assert_eq!(flattened.instructions, source.instructions);
    assert_eq!(flattened.exception_handlers, source.exception_handlers);
    assert_eq!(flattened.locals, source.locals);
    assert_eq!(flattened.init_locals, source.init_locals);
    assert_eq!(flattened.max_stack, source.max_stack);
    // Flattening is stable: a second build-and-flatten changes nothing.
    let again = BlockGraph::from_body(&flattened).unwrap().to_body();
    assert_eq!(again.instructions, flattened.instructions);
    graph
}

fn ids(raw: &[usize]) -> Vec<BlockId> {
    raw.iter().copied().map(BlockId).collect()
}

#[test]
fn conditional_round_trips_with_edges() {
    let source = Emitter::build(|e| {
        let otherwise = e.label();
        e.ldarg(0).branch(OpCode::Brfalse, otherwise);
        e.ldc_i4(1).ret();
        e.mark(otherwise);
        e.ldc_i4(0).ret();
    });
    let graph = assert_round_trips(&source);
    assert_eq!(graph.len(), 3);
    assert_eq!(graph[BlockId(0)].targets(), ids(&[2]));
    assert_eq!(graph[BlockId(0)].fall_through(), Some(BlockId(1)));
    assert_eq!(
        graph.successors(BlockId(0)).collect::<Vec<_>>(),
        ids(&[2, 1])
    );
    assert_eq!(graph.predecessors(BlockId(2)), ids(&[0]));
    assert_eq!(graph[BlockId(1)].terminator(), Terminator::Return);
    assert_eq!(graph[BlockId(0)].original_range(), Some(0..2));
    assert_eq!(graph.instructions(BlockId(2)).len(), 2);
}

#[test]
fn loop_has_a_self_edge() {
    let source = Emitter::build(|e| {
        let top = e.label();
        e.mark(top);
        e.ldarg(0).branch(OpCode::Brtrue, top);
        e.ret();
    });
    let graph = assert_round_trips(&source);
    assert_eq!(graph.len(), 2);
    assert_eq!(graph.predecessors(BlockId(0)), ids(&[0]));
}

#[test]
fn switch_keeps_repeated_cases_in_order() {
    let source = Emitter::build(|e| {
        let (a, b) = (e.label(), e.label());
        e.ldarg(0).switch(vec![b, a, b]);
        e.ldc_i4(-1).ret();
        e.mark(a);
        e.ldc_i4(10).ret();
        e.mark(b);
        e.ldc_i4(20).ret();
    });
    let graph = assert_round_trips(&source);
    let entry = &graph[graph.entry()];
    assert_eq!(entry.terminator(), Terminator::Switch);
    assert_eq!(entry.targets(), ids(&[3, 2, 3]));
    assert_eq!(entry.fall_through(), Some(BlockId(1)));
    assert_eq!(
        graph.successors(graph.entry()).collect::<Vec<_>>(),
        ids(&[3, 2, 3, 1])
    );
    assert_eq!(graph.predecessors(BlockId(3)), ids(&[0]));
}

#[test]
fn nested_try_catch_finally_round_trips() {
    // try { try { a } catch { b } } finally { c } return
    let source = Emitter::build(|e| {
        let (outer_try, inner_try, inner_catch, after_inner, finally_start, after) = (
            e.label(),
            e.label(),
            e.label(),
            e.label(),
            e.label(),
            e.label(),
        );
        e.mark(outer_try);
        e.mark(inner_try);
        e.ldarg(0)
            .op(OpCode::Pop)
            .branch(OpCode::Leave, after_inner);
        e.mark(inner_catch);
        e.op(OpCode::Pop).branch(OpCode::Leave, after_inner);
        e.mark(after_inner);
        e.branch(OpCode::Leave, after);
        e.mark(finally_start);
        e.op(OpCode::Nop).op(OpCode::Endfinally);
        e.mark(after);
        e.ret();
        e.exception_handler(
            Some(exception_type()),
            inner_try,
            inner_catch,
            inner_catch,
            after_inner,
        );
        e.exception_handler(None, outer_try, finally_start, finally_start, after);
    });
    let graph = assert_round_trips(&source);
    let regions = graph.exception_regions();
    assert_eq!(regions.len(), 2);
    assert!(matches!(regions[0].handler, RegionHandler::Catch(_)));
    assert_eq!(regions[1].handler, RegionHandler::Finally);
    assert!(regions[1].try_blocks.contains(regions[0].try_blocks.start));
    let finally_block = regions[1].handler_blocks.start;
    assert_eq!(graph[finally_block].terminator(), Terminator::EndFinally);
    assert_eq!(graph.successors(finally_block).count(), 0);
    assert_eq!(
        graph.handler_entries(),
        [
            HandlerEntry {
                block: regions[0].handler_blocks.start,
                stack: HandlerEntryStack::Exception
            },
            HandlerEntry {
                block: finally_block,
                stack: HandlerEntryStack::Empty
            },
        ]
    );
}

#[test]
fn filter_round_trips() {
    // try { a } catch when (filter) { handler } return
    let source = Emitter::build(|e| {
        let (try_start, filter_start, handler_start, after) =
            (e.label(), e.label(), e.label(), e.label());
        e.mark(try_start);
        e.ldarg(0).op(OpCode::Pop).branch(OpCode::Leave, after);
        e.mark(filter_start);
        e.op(OpCode::Pop).ldc_i4(1).op(OpCode::Endfilter);
        e.mark(handler_start);
        e.op(OpCode::Pop).op(OpCode::Rethrow);
        e.mark(after);
        e.ret();
        e.exception_filter(try_start, filter_start, filter_start, handler_start, after);
    });
    let graph = assert_round_trips(&source);
    let region = &graph.exception_regions()[0];
    let filter = region.filter_blocks().unwrap();
    assert_eq!(filter.end, region.handler_blocks.start);
    assert_eq!(graph[filter.start].terminator(), Terminator::EndFilter);
    assert_eq!(
        graph[region.handler_blocks.start].terminator(),
        Terminator::Rethrow
    );
    let entries = graph.handler_entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].block, filter.start);
    assert!(entries
        .iter()
        .all(|entry| entry.stack == HandlerEntryStack::Exception));
}

#[test]
fn fault_region_running_to_the_end_round_trips() {
    // A fault handler that is the last code in the method, so its end is the
    // end-of-method sentinel; plus `throw` and `jmp` terminators.
    let source = body(
        vec![
            Instruction::ldarg(0),                        // 0 try
            br(OpCode::Brtrue, 3),                        // 1
            br(OpCode::Leave, 6),                         // 2
            Instruction::simple(OpCode::Ldnull),          // 3
            Instruction::simple(OpCode::Throw),           // 4
            Instruction::simple(OpCode::Nop),             // 5 (unreachable)
            Instruction::new(OpCode::Jmp, Operand::None), // 6
            Instruction::simple(OpCode::Endfinally),      // 7 fault
        ],
        vec![ExceptionHandler {
            kind: HandlerKind::Fault,
            try_start: Label(0),
            try_end: Label(6),
            handler_start: Label(7),
            handler_end: Label(8),
        }],
    );
    let graph = assert_round_trips(&source);
    let region = &graph.exception_regions()[0];
    assert_eq!(region.handler_blocks.end, BlockId(graph.len()));
    let jmp_block = graph
        .block_ids()
        .find(|&id| graph[id].terminator() == Terminator::Jmp)
        .unwrap();
    assert_eq!(graph.successors(jmp_block).count(), 0);
    assert_eq!(graph[BlockId(2)].terminator(), Terminator::Throw);
    assert_eq!(graph[BlockId(1)].terminator(), Terminator::Leave);
}

#[test]
fn varied_bodies_round_trip_exactly() {
    let catch_type = exception_type();
    let bodies = [
        Emitter::build(|e| {
            e.ldarg(0);
            e.if_else(
                |e| {
                    e.ldc_i4(1).stloc(0);
                },
                |e| {
                    e.ldc_i4(2).stloc(0);
                },
            );
            e.ldloc(0).ret();
        }),
        Emitter::build(|e| {
            e.while_loop(
                |e| {
                    e.ldarg(0);
                },
                |e| {
                    e.ldarg(1).op(OpCode::Pop);
                },
            );
            e.ret();
        }),
        Emitter::build(|e| {
            e.try_catch(
                catch_type.clone(),
                |e| {
                    e.ldarg(0).op(OpCode::Pop);
                },
                |e| {
                    e.op(OpCode::Pop);
                },
            );
            e.ret();
        }),
        // A branch straight to the next block and a fall-through into a
        // branch target.
        body(
            vec![
                br(OpCode::Br_S, 1),
                Instruction::ldarg(0),
                br(OpCode::Brfalse_S, 4),
                Instruction::simple(OpCode::Nop),
                Instruction::ret(),
            ],
            Vec::new(),
        ),
        // A single instruction.
        body(vec![Instruction::ret()], Vec::new()),
    ];
    for source in &bodies {
        assert_round_trips(source);
    }
}

#[test]
fn malformed_bodies_are_rejected() {
    assert_eq!(
        BlockGraph::from_body(&body(Vec::new(), Vec::new())).unwrap_err(),
        CfgError::EmptyBody
    );
    assert_eq!(
        BlockGraph::from_body(&body(vec![br(OpCode::Br, 1)], Vec::new())).unwrap_err(),
        CfgError::BranchOutOfRange {
            instruction: 0,
            target: 1
        }
    );
    let handler = |try_start, try_end, handler_start, handler_end| ExceptionHandler {
        kind: HandlerKind::Finally,
        try_start: Label(try_start),
        try_end: Label(try_end),
        handler_start: Label(handler_start),
        handler_end: Label(handler_end),
    };
    let code = || vec![Instruction::simple(OpCode::Nop), Instruction::ret()];
    assert_eq!(
        BlockGraph::from_body(&body(code(), vec![handler(0, 1, 1, 3)])).unwrap_err(),
        CfgError::HandlerLabelOutOfRange { label: 3 }
    );
    assert_eq!(
        BlockGraph::from_body(&body(code(), vec![handler(1, 1, 1, 2)])).unwrap_err(),
        CfgError::HandlerRangeEmpty { handler: 0 }
    );
    assert_eq!(
        CfgError::BranchOutOfRange {
            instruction: 4,
            target: 9
        }
        .to_string(),
        "branch at 4 targets 9, past the end"
    );
}

/// A handler whose end block is dropped ends where the next surviving block
/// starts, not at the end of the method (which would pull the code after it
/// into the handler).
#[test]
fn dropped_region_end_moves_to_the_next_survivor() {
    let source = Emitter::build(|e| {
        let (try_start, handler_start, dead, after) = (e.label(), e.label(), e.label(), e.label());
        e.mark(try_start);
        e.op(OpCode::Nop).branch(OpCode::Leave, after);
        e.mark(handler_start);
        e.op(OpCode::Pop).branch(OpCode::Leave, after);
        e.mark(dead);
        e.ldc_i4(1).op(OpCode::Pop).branch(OpCode::Br, after);
        e.mark(after);
        e.ret();
        e.exception_handler(None, try_start, handler_start, handler_start, dead);
    });
    let mut graph = BlockGraph::from_body(&source).unwrap();
    assert!(graph.remove_unreachable());
    assert!(!graph.remove_unreachable());
    let flattened = graph.to_body();
    let ret = flattened
        .instructions
        .iter()
        .position(|i| i.opcode == OpCode::Ret)
        .unwrap();
    assert_eq!(flattened.exception_handlers[0].handler_end.0, ret);
    assert_eq!(flattened.instructions.len(), 5);
    assert_eq!(graph.predecessors(BlockId(2)), ids(&[0, 1]));
}

#[test]
fn unreachable_removal_keeps_filters_and_remaps_edges() {
    let source = body(
        vec![
            br(OpCode::Br, 2),                      // 0  -> 2
            Instruction::simple(OpCode::Nop),       // 1  dead
            br(OpCode::Leave, 7),                   // 2  try
            Instruction::simple(OpCode::Pop),       // 3  filter
            Instruction::ldc_i4(1),                 // 4
            Instruction::simple(OpCode::Endfilter), // 5
            br(OpCode::Leave, 7),                   // 6  handler (pop elided)
            Instruction::ret(),                     // 7
        ],
        vec![ExceptionHandler {
            kind: HandlerKind::Filter(Label(3)),
            try_start: Label(2),
            try_end: Label(3),
            handler_start: Label(6),
            handler_end: Label(7),
        }],
    );
    let mut graph = BlockGraph::from_body(&source).unwrap();
    assert!(graph.remove_unreachable());
    let flattened = graph.to_body();
    let handler = &flattened.exception_handlers[0];
    assert_eq!(handler.kind, HandlerKind::Filter(Label(2)));
    assert_eq!((handler.try_start, handler.try_end), (Label(1), Label(2)));
    assert_eq!(
        (handler.handler_start, handler.handler_end),
        (Label(5), Label(6))
    );
    assert_eq!(flattened.instructions[0], br(OpCode::Br, 1));
}

#[test]
fn edge_edits_keep_predecessors_current() {
    let source = Emitter::build(|e| {
        let otherwise = e.label();
        e.ldarg(0).branch(OpCode::Brfalse, otherwise);
        e.ldc_i4(1).ret();
        e.mark(otherwise);
        e.ldc_i4(0).ret();
    });
    let mut graph = BlockGraph::from_body(&source).unwrap();
    let entry = graph.entry();
    assert!(!graph.redirect_edge(entry, BlockId(2), BlockId(2)));
    assert!(!graph.redirect_edge(entry, BlockId(0), BlockId(1)));
    assert!(graph.redirect_edge(entry, BlockId(2), BlockId(1)));
    assert_eq!(graph[entry].targets(), ids(&[1]));
    assert_eq!(graph.predecessors(BlockId(1)), ids(&[0]));
    assert!(graph.predecessors(BlockId(2)).is_empty());

    graph.set_targets(entry, ids(&[2]));
    graph.set_fall_through(entry, None);
    assert!(graph.predecessors(BlockId(1)).is_empty());
    assert_eq!(graph.predecessors(BlockId(2)), ids(&[0]));
}

#[test]
fn reorder_inserts_branches_for_broken_fall_through() {
    // 0: ldarg.0; brfalse 2 | 1: ldc.i4.1; ret | 2: ldc.i4.0; ret
    let source = Emitter::build(|e| {
        let otherwise = e.label();
        e.ldarg(0).branch(OpCode::Brfalse, otherwise);
        e.ldc_i4(1).ret();
        e.mark(otherwise);
        e.ldc_i4(0).ret();
    });
    let mut graph = BlockGraph::from_body(&source).unwrap();
    assert_eq!(
        graph.reorder(&ids(&[1, 0, 2])),
        Err(CfgError::LayoutMovesEntry)
    );
    assert_eq!(
        graph.reorder(&ids(&[0, 1, 1])),
        Err(CfgError::LayoutNotPermutation { block_count: 3 })
    );
    graph.reorder(&ids(&[0, 2, 1])).unwrap();
    let flattened = graph.to_body();
    let expected = [
        Instruction::ldarg(0),
        br(OpCode::Brfalse, 3), // the old block 2, now laid out next
        br(OpCode::Br, 5),      // the not-taken side, no longer adjacent
        Instruction::ldc_i4(0),
        Instruction::ret(),
        Instruction::ldc_i4(1),
        Instruction::ret(),
    ];
    assert_eq!(flattened.instructions, expected);
}

#[test]
fn reorder_refuses_to_split_a_region() {
    let source = Emitter::build(|e| {
        e.try_catch(
            exception_type(),
            |e| {
                e.ldarg(0).op(OpCode::Pop);
            },
            |e| {
                e.op(OpCode::Pop);
            },
        );
        e.ret();
    });
    let mut graph = BlockGraph::from_body(&source).unwrap();
    assert_eq!(graph.len(), 3);
    // Moving the handler after the `ret` block keeps each region contiguous.
    graph.reorder(&ids(&[0, 2, 1])).unwrap();
    let flattened = graph.to_body();
    let handler = &flattened.exception_handlers[0];
    assert_eq!(
        (handler.handler_start, handler.handler_end),
        (Label(4), Label(6))
    );
    assert_eq!(flattened.instructions[1].opcode, OpCode::Pop);
    assert_eq!(flattened.instructions[2], br(OpCode::Leave, 3));
    assert_eq!(flattened.instructions[5], br(OpCode::Leave, 3));

    // A region of three blocks with a stranger between them is refused.
    let two_block_try = body(
        vec![
            Instruction::ldarg(0),            // 0 try: block 0
            br(OpCode::Brfalse, 3),           // 1
            Instruction::simple(OpCode::Nop), // 2 try: block 1
            br(OpCode::Leave, 6),             // 3 try: block 2
            Instruction::simple(OpCode::Pop), // 4 catch: block 3
            br(OpCode::Leave, 6),             // 5
            Instruction::ret(),               // 6 block 4
        ],
        vec![ExceptionHandler {
            kind: HandlerKind::Catch(exception_type()),
            try_start: Label(0),
            try_end: Label(4),
            handler_start: Label(4),
            handler_end: Label(6),
        }],
    );
    let mut graph = BlockGraph::from_body(&two_block_try).unwrap();
    let layout: Vec<BlockId> = ids(&[0, 3, 1, 2, 4]);
    assert_eq!(
        graph.reorder(&layout),
        Err(CfgError::LayoutSplitsRegion { region: 0 })
    );
}

/// A region is entered at its first block, so a layout that keeps its blocks
/// together but starts with another one is refused.
#[test]
fn reorder_refuses_to_move_a_region_entry() {
    let two_block_try = body(
        vec![
            Instruction::ldarg(0),            // 0 try: block 0
            br(OpCode::Brfalse, 3),           // 1
            Instruction::simple(OpCode::Nop), // 2 try: block 1
            br(OpCode::Leave, 9),             // 3 try: block 2
            Instruction::simple(OpCode::Pop), // 4 catch: block 3
            Instruction::ldarg(0),            // 5
            br(OpCode::Brfalse, 8),           // 6
            Instruction::simple(OpCode::Nop), // 7 catch: block 4
            br(OpCode::Leave, 9),             // 8 catch: block 5
            Instruction::ret(),               // 9 block 6
        ],
        vec![ExceptionHandler {
            kind: HandlerKind::Catch(exception_type()),
            try_start: Label(0),
            try_end: Label(4),
            handler_start: Label(4),
            handler_end: Label(9),
        }],
    );
    let graph = BlockGraph::from_body(&two_block_try).unwrap();
    assert_eq!(graph.len(), 7);

    // The handler's blocks stay together, but its entry (block 3) is no
    // longer its first block.
    let mut moved_handler = graph.clone();
    assert_eq!(
        moved_handler.reorder(&ids(&[0, 1, 2, 4, 3, 5, 6])),
        Err(CfgError::LayoutMovesRegionEntry { region: 0 })
    );
    // The failed reorder left the graph alone.
    assert_eq!(moved_handler.to_body(), two_block_try);

    // Blocks after the entry may be laid out in any order.
    let mut shuffled = graph.clone();
    shuffled.reorder(&ids(&[0, 2, 1, 3, 5, 4, 6])).unwrap();
    let flattened = shuffled.try_to_body().unwrap();
    let handler = &flattened.exception_handlers[0];
    assert_eq!(handler.try_start, Label(0));
    assert_eq!(
        flattened.instructions[handler.handler_start.0].opcode,
        OpCode::Pop
    );
}

#[test]
fn validated_flatten_reports_missing_edges() {
    let source = Emitter::build(|e| {
        let otherwise = e.label();
        e.ldarg(0).branch(OpCode::Brfalse, otherwise);
        e.ldc_i4(1).ret();
        e.mark(otherwise);
        e.ldc_i4(0).ret();
    });
    let graph = BlockGraph::from_body(&source).unwrap();
    assert_eq!(graph.try_to_body().unwrap(), graph.to_body());
    assert_eq!(graph.clone().into_body(), graph.to_body());

    let mut no_target = graph.clone();
    no_target.set_targets(BlockId(0), Vec::new());
    assert_eq!(
        no_target.try_to_body(),
        Err(CfgError::MissingBranchTarget { block: 0 })
    );
    let mut two_targets = graph.clone();
    two_targets.set_targets(BlockId(0), ids(&[1, 2]));
    assert_eq!(
        two_targets.try_to_body(),
        Err(CfgError::MissingBranchTarget { block: 0 })
    );

    let mut no_fall_through = graph.clone();
    no_fall_through.set_fall_through(BlockId(0), None);
    assert_eq!(
        no_fall_through.try_to_body(),
        Err(CfgError::MissingFallThrough { block: 0 })
    );

    // A block added without a terminator runs off its end.
    let mut open_ended = graph.clone();
    let added = open_ended.push_block(Block::new(vec![Instruction::simple(OpCode::Nop)]));
    assert_eq!(
        open_ended.try_to_body(),
        Err(CfgError::MissingFallThrough { block: added.0 })
    );
    open_ended.set_fall_through(added, Some(BlockId(1)));
    let flattened = open_ended.try_to_body().unwrap();
    assert_eq!(flattened.instructions.last(), Some(&br(OpCode::Br, 2)));
}

/// A `try` nothing reaches takes its handler with it, and the region goes.
#[test]
fn unreachable_try_drops_its_region_and_handler() {
    let source = body(
        vec![
            br(OpCode::Br, 6),                // 0 -> ret, skipping the try
            Instruction::simple(OpCode::Nop), // 1 try (dead)
            br(OpCode::Leave, 6),             // 2
            Instruction::simple(OpCode::Pop), // 3 catch (dead)
            br(OpCode::Leave, 6),             // 4
            Instruction::simple(OpCode::Nop), // 5 dead
            Instruction::ret(),               // 6
        ],
        vec![ExceptionHandler {
            kind: HandlerKind::Catch(exception_type()),
            try_start: Label(1),
            try_end: Label(3),
            handler_start: Label(3),
            handler_end: Label(5),
        }],
    );
    let mut graph = BlockGraph::from_body(&source).unwrap();
    assert!(graph.remove_unreachable());
    assert!(graph.exception_regions().is_empty());
    let flattened = graph.try_to_body().unwrap();
    assert_eq!(
        flattened.instructions,
        [br(OpCode::Br, 1), Instruction::ret()]
    );
    assert!(flattened.exception_handlers.is_empty());
}

/// A handler reached only through its region keeps the `try` of a second
/// region alive, and so that region's handler too.
#[test]
fn handlers_keep_the_regions_they_enter_alive() {
    let source = body(
        vec![
            Instruction::simple(OpCode::Nop), // 0 try A
            br(OpCode::Leave, 7),             // 1
            Instruction::simple(OpCode::Pop), // 2 catch A, holding try B
            br(OpCode::Leave, 7),             // 3
            Instruction::simple(OpCode::Pop), // 4 catch B
            br(OpCode::Leave, 7),             // 5
            Instruction::simple(OpCode::Nop), // 6 dead
            Instruction::ret(),               // 7
        ],
        vec![
            ExceptionHandler {
                kind: HandlerKind::Catch(exception_type()),
                try_start: Label(2),
                try_end: Label(4),
                handler_start: Label(4),
                handler_end: Label(6),
            },
            ExceptionHandler {
                kind: HandlerKind::Catch(exception_type()),
                try_start: Label(0),
                try_end: Label(2),
                handler_start: Label(2),
                handler_end: Label(6),
            },
        ],
    );
    let mut graph = BlockGraph::from_body(&source).unwrap();
    assert!(graph.remove_unreachable());
    assert_eq!(graph.exception_regions().len(), 2);
    let flattened = graph.try_to_body().unwrap();
    assert_eq!(flattened.instructions.len(), 7);
    assert_eq!(flattened.exception_handlers[0].handler_end, Label(6));
}

#[test]
fn regions_can_be_removed_and_added() {
    let source = Emitter::build(|e| {
        e.try_catch(
            exception_type(),
            |e| {
                e.ldarg(0).op(OpCode::Pop);
            },
            |e| {
                e.op(OpCode::Pop);
            },
        );
        e.ret();
    });
    let mut graph = BlockGraph::from_body(&source).unwrap();
    let region = graph.remove_region(0);
    assert!(graph.exception_regions().is_empty());
    assert!(graph.handler_entries().is_empty());

    // Without its region the handler is plain unreachable code.
    let mut without = graph.clone();
    assert!(without.remove_unreachable());
    assert_eq!(without.len(), 2);

    let empty = BlockRange {
        start: BlockId(1),
        end: BlockId(1),
    };
    assert_eq!(
        graph.push_region(ExceptionRegion {
            try_blocks: empty,
            ..region.clone()
        }),
        Err(CfgError::RegionRangeInvalid { part: "try" })
    );
    let past_end = BlockRange {
        start: BlockId(1),
        end: BlockId(9),
    };
    assert_eq!(
        graph.push_region(ExceptionRegion {
            handler_blocks: past_end,
            ..region.clone()
        }),
        Err(CfgError::RegionRangeInvalid { part: "handler" })
    );
    assert_eq!(
        graph.push_region(ExceptionRegion {
            handler: RegionHandler::Filter {
                filter_start: BlockId(2),
            },
            ..region.clone()
        }),
        Err(CfgError::RegionRangeInvalid { part: "filter" })
    );
    assert!(graph.exception_regions().is_empty());

    assert_eq!(graph.push_region(region), Ok(0));
    assert_eq!(graph.try_to_body().unwrap(), source);
}

#[test]
fn pushed_block_lies_outside_regions_and_can_be_wired() {
    let source = Emitter::build(|e| {
        e.try_catch(
            exception_type(),
            |e| {
                e.ldarg(0).op(OpCode::Pop);
            },
            |e| {
                e.op(OpCode::Pop);
            },
        );
        e.ret();
    });
    let mut graph = BlockGraph::from_body(&source).unwrap();
    let ret_block = BlockId(2);
    let added = graph.push_block(Block::new(vec![
        Instruction::simple(OpCode::Nop),
        br(OpCode::Br, 0),
    ]));
    graph.set_targets(added, vec![ret_block]);
    assert_eq!(graph.predecessors(ret_block), ids(&[0, 1, 3]));
    let flattened = graph.to_body();
    assert_eq!(flattened.instructions.len(), 8);
    assert_eq!(flattened.instructions[7], br(OpCode::Br, 5));
    assert_eq!(flattened.exception_handlers, source.exception_handlers);
}

#[test]
fn terminators_classify_every_control_transfer() {
    let cases = [
        (Instruction::simple(OpCode::Nop), Terminator::FallThrough),
        (Instruction::simple(OpCode::Call), Terminator::FallThrough),
        (br(OpCode::Br_S, 0), Terminator::Branch),
        (br(OpCode::Leave_S, 0), Terminator::Leave),
        (br(OpCode::Beq, 0), Terminator::ConditionalBranch),
        (
            Instruction::new(OpCode::Switch, Operand::Switch(Vec::new())),
            Terminator::Switch,
        ),
        (Instruction::ret(), Terminator::Return),
        (Instruction::simple(OpCode::Throw), Terminator::Throw),
        (Instruction::simple(OpCode::Rethrow), Terminator::Rethrow),
        (
            Instruction::simple(OpCode::Endfinally),
            Terminator::EndFinally,
        ),
        (
            Instruction::simple(OpCode::Endfilter),
            Terminator::EndFilter,
        ),
        (
            Instruction::new(OpCode::Jmp, Operand::None),
            Terminator::Jmp,
        ),
    ];
    for (instruction, expected) in cases {
        assert_eq!(
            Terminator::of(&instruction),
            expected,
            "{:?}",
            instruction.opcode
        );
    }
    assert!(Terminator::Switch.can_fall_through());
    assert!(!Terminator::Leave.can_fall_through());
    assert!(Terminator::Leave.has_targets());
    assert!(!Terminator::Jmp.has_targets());
}
