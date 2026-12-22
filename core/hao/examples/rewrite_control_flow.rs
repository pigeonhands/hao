//! Rewrites the control flow of one method: prints its IL and basic blocks,
//! removes jumps to jumps and the blocks that become unreachable, marks the
//! method entry, and prints the result.
//!
//! ```sh
//! core/hao/tests/fixtures/build.sh
//! cargo run --example rewrite_control_flow -- \
//!     core/hao/tests/fixtures/out/Sample.dll Sample.Calc Classify out/Sample.dll
//! ```
//!
//! The output path is optional; without it nothing is written.

use hao::dotnet::il::cfg::{BlockGraph, BlockId, Terminator};
use hao::prelude::*;

/// Points every edge that leads to a block holding only a `br` at that
/// branch's own target. Returns how many edges moved.
fn thread_jumps(graph: &mut BlockGraph) -> usize {
    let mut moved = 0;
    for id in graph.block_ids().collect::<Vec<BlockId>>() {
        let block = graph.block(id);
        if block.instructions.len() != 1 || block.terminator() != Terminator::Branch {
            continue;
        }
        let target = block.targets()[0];
        if target == id {
            continue;
        }
        for predecessor in graph.predecessors(id).to_vec() {
            if graph.redirect_edge(predecessor, id, target) {
                moved += 1;
            }
        }
    }
    moved
}

fn print_blocks(graph: &BlockGraph) {
    for id in graph.block_ids() {
        let block = graph.block(id);
        println!(
            "  block {}: {} instruction(s), {:?}, targets {:?}, falls through to {:?}",
            id.index(),
            block.instructions.len(),
            block.terminator(),
            block.targets(),
            block.fall_through(),
        );
    }
    for region in graph.exception_regions() {
        println!("  region: {region:?}");
    }
}

fn main() -> hao::error::Result<()> {
    let mut args = std::env::args().skip(1);
    let (input, type_name, method_name) = match (args.next(), args.next(), args.next()) {
        (Some(input), Some(type_name), Some(method_name)) => (input, type_name, method_name),
        _ => panic!("usage: rewrite_control_flow <input.dll> <Type> <Method> [output.dll]"),
    };
    let output = args.next();
    let module = Module::from_path_no_resolve(&input)?;
    let method = module
        .find_method(&type_name, &method_name)
        .unwrap_or_else(|| panic!("no method {type_name}::{method_name}"));
    let body = method.get().body.clone().expect("the method has a body");
    println!("before:\n{}", body.disassemble());

    let mut graph = BlockGraph::from_body(&body).expect("a well-formed body");
    println!("blocks:");
    print_blocks(&graph);

    // An edge may not be moved across the boundary of a protected region, so
    // only methods without exception handlers are threaded here.
    let moved = if graph.exception_regions().is_empty() {
        thread_jumps(&mut graph)
    } else {
        0
    };
    let removed = graph.remove_unreachable();
    println!("moved {moved} edge(s); removed unreachable blocks: {removed}");

    // Flattening recomputes every branch operand and handler boundary, and
    // reports a block left without an edge it needs.
    let mut rewritten = graph.try_to_body().expect("the edited graph is consistent");

    // Mark the method entry. `insert_at` puts the marker where branches back
    // to the first instruction reach it too.
    rewritten.edit(|editor| {
        editor.insert_at(0, [Instruction::simple(OpCode::Nop)]);
    });
    println!("after:\n{}", rewritten.disassemble());

    method.get_mut().body = Some(rewritten);
    if let Some(output) = output {
        if let Some(directory) = std::path::Path::new(&output).parent() {
            std::fs::create_dir_all(directory).ok();
        }
        module.write_to_path(&output)?;
        println!("wrote {output}");
    }
    Ok(())
}
