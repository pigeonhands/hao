//! `compute_max_stack` and `stack_heights` over real compiler output: the
//! test sample and, when a .NET runtime is installed, a few framework
//! assemblies. `compute_max_stack` must give exactly what the original
//! standalone walk gave (kept below as the reference), so written bodies are
//! unchanged, and the strict `stack_heights` must accept every body.

mod common;

use hao::dotnet::il::{
    compute_max_stack, stack_heights, ExceptionHandler, FlowControl, HandlerKind, Instruction,
    OpCode, Operand,
};
use hao::prelude::*;

/// The max-stack walk as the writer did it before it was built on the shared
/// stack-height walk (except that `jmp`, which ends a path, now ends it there).
fn reference_max_stack(
    instructions: &[Instruction],
    handlers: &[ExceptionHandler],
    returns_value: bool,
) -> u16 {
    let mut heights: Vec<Option<i32>> = vec![None; instructions.len() + 1];
    let mut work = vec![(0usize, 0i32)];
    for h in handlers {
        let start_height = match h.kind {
            HandlerKind::Catch(_) | HandlerKind::Filter(_) => 1,
            _ => 0,
        };
        work.push((h.handler_start.0, start_height));
        if let HandlerKind::Filter(f) = h.kind {
            work.push((f.0, 1));
        }
    }
    let mut max = 0;
    while let Some((mut index, mut height)) = work.pop() {
        loop {
            if index >= instructions.len() || heights[index].is_some() {
                break;
            }
            heights[index] = Some(height);
            max = max.max(height);
            let instruction = &instructions[index];
            let (pop, push) = instruction.stack_delta(returns_value);
            height = (height - pop).max(0) + push;
            max = max.max(height);
            match instruction.opcode.flow_control() {
                FlowControl::Branch => {
                    let Operand::Target(t) = instruction.operand else {
                        break;
                    };
                    if matches!(instruction.opcode, OpCode::Leave | OpCode::Leave_S) {
                        height = 0;
                    }
                    index = t.0;
                    continue;
                }
                FlowControl::CondBranch => match &instruction.operand {
                    Operand::Target(t) => work.push((t.0, height)),
                    Operand::Switch(ts) => work.extend(ts.iter().map(|t| (t.0, height))),
                    _ => {}
                },
                FlowControl::Return | FlowControl::Throw => break,
                _ if instruction.opcode == OpCode::Jmp => break,
                _ => {}
            }
            index += 1;
        }
    }
    max as u16
}

/// Checks every method body of `module`; returns how many were checked.
fn check_module(module: &Module, name: &str) -> usize {
    let mut checked = 0;
    for method in module.all_methods() {
        let method = method.get();
        let Some(body) = method.body.as_ref() else {
            continue;
        };
        let returns_value = !method.signature.ret.is_void();
        let computed =
            compute_max_stack(&body.instructions, &body.exception_handlers, returns_value).unwrap();
        let reference =
            reference_max_stack(&body.instructions, &body.exception_handlers, returns_value);
        assert_eq!(
            computed, reference,
            "{name}: max stack of {} changed",
            method.name
        );
        let heights = stack_heights(body, returns_value)
            .unwrap_or_else(|error| panic!("{name}: {}: {error}", method.name));
        let deepest_entry = heights.iter().flatten().copied().max().unwrap_or(0);
        assert!(deepest_entry <= computed, "{name}: {}", method.name);
        checked += 1;
    }
    checked
}

#[test]
fn sample_max_stack_is_unchanged() {
    let Some(sample) = common::sample() else {
        return;
    };
    let module = Module::from_bytes(&sample.bytes).unwrap();
    assert!(check_module(&module, sample.file_name) > 10);
}

#[test]
fn framework_max_stack_is_unchanged() {
    let Some(dir) = hao::resolver::PathAssemblyResolver::find_framework_dir() else {
        eprintln!("skipping: no .NET runtime found");
        return;
    };
    for name in [
        "System.Private.CoreLib.dll",
        "System.Linq.dll",
        "System.Collections.dll",
        "System.Text.RegularExpressions.dll",
    ] {
        let module = Module::from_path_no_resolve(dir.join(name)).unwrap();
        let checked = check_module(&module, name);
        assert!(checked > 100, "{name}: only {checked} bodies");
    }
}
