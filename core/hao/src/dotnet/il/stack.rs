//! Evaluation-stack heights (ECMA-335 III.1.7.5): how many values are on the
//! stack before each instruction of a body.
//!
//! [`stack_heights`] walks every path from the method entry and every handler
//! entry, checks that paths agree where they meet and that nothing pops more
//! than is there, and reports the height before each reachable instruction:
//!
//! ```
//! use hao::dotnet::il::{stack_heights, Emitter, OpCode};
//!
//! // return a + b * 2
//! let body = Emitter::build(|e| {
//!     e.ldarg(0).ldarg(1).ldc_i4(2).op(OpCode::Mul).op(OpCode::Add).ret();
//! });
//! let heights = stack_heights(&body, true).unwrap();
//! assert_eq!(heights, [Some(0), Some(1), Some(2), Some(3), Some(2), Some(1)]);
//! ```
//!
//! [`compute_max_stack`] is the writer's lenient variant of the same walk: it
//! accepts malformed bodies (clamping underflows, keeping the first height seen
//! at a merge) so any body can still be written.

use super::{ExceptionHandler, FlowControl, HandlerKind, Instruction, MethodBody, OpCode, Operand};
use crate::dotnet::signature::MethodSig;
use crate::error::{HaoError, Result};

/// Why [`stack_heights`] rejected a body: the stack is not statically
/// consistent, as verifiable CIL requires.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StackError {
    /// Instruction `instruction` pops `pops` values but only `height` are on the stack.
    #[error("instruction {instruction} pops {pops} values with only {height} on the stack")]
    Underflow {
        /// Index of the instruction.
        instruction: usize,
        /// Height before it.
        height: u16,
        /// Values it pops.
        pops: u16,
    },
    /// Two paths reach `instruction` with different stack heights.
    #[error("stack heights {recorded} and {incoming} meet at instruction {instruction}")]
    HeightMismatch {
        /// Index of the instruction where the paths meet.
        instruction: usize,
        /// Height from the path walked first.
        recorded: u16,
        /// Height from the other path.
        incoming: u16,
    },
    /// A branch or `switch` at `instruction` targets `target`, past the end of the body.
    #[error("instruction {instruction} branches to {target}, past the end of the body")]
    BranchOutOfRange {
        /// Index of the branch.
        instruction: usize,
        /// The target index.
        target: usize,
    },
    /// Exception handler `handler` starts (or has its filter) at `label`, past the end.
    #[error("exception handler {handler} starts at {label}, past the end of the body")]
    HandlerOutOfRange {
        /// Index into [`MethodBody::exception_handlers`].
        handler: usize,
        /// The out-of-range handler or filter start.
        label: usize,
    },
    /// The stack grows past `u16::MAX` values at `instruction`.
    #[error(
        "the stack grows past {} values at instruction {instruction}",
        u16::MAX
    )]
    Overflow {
        /// Index of the instruction.
        instruction: usize,
    },
}

/// The evaluation-stack height before each instruction of `body`.
///
/// The walk starts at instruction 0 with an empty stack and at every handler:
/// a `catch` handler and a filter (both its filter block and its handler) start
/// with the exception object on the stack (height 1), `finally` and `fault`
/// handlers with an empty one. `leave` empties the stack. `returns_value` says
/// whether the method returns a value, i.e. whether `ret` pops one.
///
/// Instructions no path reaches are `None`. Control that runs past the last
/// instruction (or branches to the end label) simply ends that path; it is not
/// reported here.
///
/// Errors when the heights are not consistent: a pop from too short a stack,
/// two paths meeting with different heights, or a branch or handler past the
/// end.
///
/// ```
/// use hao::dotnet::il::{stack_heights, Instruction, MethodBody, OpCode, StackError};
///
/// let body = MethodBody {
///     instructions: vec![Instruction::simple(OpCode::Pop), Instruction::ret()],
///     ..Default::default()
/// };
/// assert!(matches!(
///     stack_heights(&body, false),
///     Err(StackError::Underflow { instruction: 0, .. })
/// ));
/// ```
pub fn stack_heights(
    body: &MethodBody,
    returns_value: bool,
) -> std::result::Result<Vec<Option<u16>>, StackError> {
    let walk = walk(
        &body.instructions,
        &body.exception_handlers,
        returns_value,
        Policy::Strict,
    )?;
    Ok(walk
        .heights
        .into_iter()
        .map(|height| height.map(|h| h as u16))
        .collect())
}

impl MethodBody {
    /// The evaluation-stack height before each instruction; see [`stack_heights`].
    ///
    /// ```
    /// use hao::dotnet::il::Emitter;
    ///
    /// let body = Emitter::build(|e| {
    ///     e.ldarg(0).ret();
    /// });
    /// assert_eq!(body.stack_heights(true).unwrap(), [Some(0), Some(1)]);
    /// ```
    pub fn stack_heights(
        &self,
        returns_value: bool,
    ) -> std::result::Result<Vec<Option<u16>>, StackError> {
        stack_heights(self, returns_value)
    }
}

/// The maximum evaluation stack depth reached by `instructions`.
///
/// Unlike [`stack_heights`] this never rejects a body for an inconsistent stack:
/// an underflow is clamped to an empty stack, the first height to reach a merge
/// point wins, and branches past the end are ignored, so that malformed (e.g.
/// obfuscated) bodies can still be written. It errors only when the depth does
/// not fit `u16`.
pub fn compute_max_stack(
    instructions: &[Instruction],
    handlers: &[ExceptionHandler],
    returns_value: bool,
) -> Result<u16> {
    let walk = walk(instructions, handlers, returns_value, Policy::Lenient)
        .map_err(|error| HaoError::WriteError(error.to_string()))?;
    u16::try_from(walk.max).map_err(|_| HaoError::WriteError("max stack overflow".into()))
}

/// How many values `instruction` pops and pushes; `ret` pops one when `returns_value`.
pub(crate) fn stack_effect(instruction: &Instruction, returns_value: bool) -> (i32, i32) {
    let effect = |sig: Option<&MethodSig>| stack_effect_with(instruction, sig, returns_value);
    // The signature is read in place: a token's from its entry, `calli`'s
    // from the operand.
    match &instruction.operand {
        Operand::Token(t) => t
            .with_method_sig(|sig| effect(Some(sig)))
            .unwrap_or_else(|| effect(None)),
        Operand::Sig(sig) => effect(Some(sig)),
        _ => effect(None),
    }
}

/// [`stack_effect`] given the instruction's method signature, if it has one.
fn stack_effect_with(
    instruction: &Instruction,
    sig: Option<&MethodSig>,
    returns_value: bool,
) -> (i32, i32) {
    let behaviour = instruction.opcode.stack_behaviour();
    let pop = match (behaviour.pop, instruction.opcode, sig) {
        (Some(n), _, _) => n as i32,
        (None, OpCode::Ret, _) => returns_value as i32,
        (None, OpCode::Newobj, Some(sig)) => sig.stack_argument_count(false) as i32,
        (None, OpCode::Calli, Some(sig)) => sig.stack_argument_count(true) as i32 + 1,
        (None, _, Some(sig)) => sig.stack_argument_count(true) as i32,
        (None, _, None) => 0,
    };
    let push = match (behaviour.push, sig) {
        (Some(n), _) => n as i32,
        (None, Some(sig)) => !sig.ret.is_void() as i32,
        (None, None) => 0,
    };
    (pop, push)
}

/// What the walk does with a body whose stack is inconsistent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policy {
    /// Report it as a [`StackError`].
    Strict,
    /// Carry on: clamp underflows, keep the first height at a merge, ignore
    /// out-of-range branches and handlers.
    Lenient,
}

struct Walk {
    /// Height before each instruction (`None` if unreachable).
    heights: Vec<Option<i32>>,
    /// The deepest the stack gets, before or after any instruction.
    max: i32,
}

fn walk(
    instructions: &[Instruction],
    handlers: &[ExceptionHandler],
    returns_value: bool,
    policy: Policy,
) -> std::result::Result<Walk, StackError> {
    let strict = policy == Policy::Strict;
    let len = instructions.len();
    let mut heights: Vec<Option<i32>> = vec![None; len];
    let mut work = vec![(0usize, 0i32)];
    for (handler_index, handler) in handlers.iter().enumerate() {
        let start_height = match handler.kind {
            HandlerKind::Catch(_) | HandlerKind::Filter(_) => 1,
            HandlerKind::Finally | HandlerKind::Fault => 0,
        };
        let mut entries = vec![(handler.handler_start.0, start_height)];
        if let HandlerKind::Filter(filter_start) = handler.kind {
            entries.push((filter_start.0, 1));
        }
        for (label, height) in entries {
            if strict && label > len {
                return Err(StackError::HandlerOutOfRange {
                    handler: handler_index,
                    label,
                });
            }
            work.push((label, height));
        }
    }

    let mut max = 0;
    while let Some((mut index, mut height)) = work.pop() {
        while index < len {
            match heights[index] {
                Some(recorded) if strict && recorded != height => {
                    return Err(StackError::HeightMismatch {
                        instruction: index,
                        recorded: recorded as u16,
                        incoming: height as u16,
                    });
                }
                Some(_) => break,
                None => heights[index] = Some(height),
            }
            // Count the height on entry as well as after: a catch handler starts
            // with the exception on the stack, and if its first instruction pops
            // it, that entry height is the method's peak.
            max = max.max(height);
            let instruction = &instructions[index];
            let (pop, push) = stack_effect(instruction, returns_value);
            if strict && height < pop {
                return Err(StackError::Underflow {
                    instruction: index,
                    height: height as u16,
                    pops: pop as u16,
                });
            }
            height = (height - pop).max(0) + push;
            if strict && height > u16::MAX as i32 {
                return Err(StackError::Overflow { instruction: index });
            }
            max = max.max(height);

            let mut push_target = |target: usize, height: i32| {
                if strict && target > len {
                    return Err(StackError::BranchOutOfRange {
                        instruction: index,
                        target,
                    });
                }
                work.push((target, height));
                Ok(())
            };
            match instruction.opcode.flow_control() {
                FlowControl::Branch => {
                    let Operand::Target(target) = instruction.operand else {
                        break;
                    };
                    if matches!(instruction.opcode, OpCode::Leave | OpCode::Leave_S) {
                        height = 0;
                    }
                    if strict && target.0 > len {
                        return Err(StackError::BranchOutOfRange {
                            instruction: index,
                            target: target.0,
                        });
                    }
                    index = target.0;
                    continue;
                }
                FlowControl::CondBranch => match &instruction.operand {
                    Operand::Target(target) => push_target(target.0, height)?,
                    Operand::Switch(targets) => {
                        for target in targets {
                            push_target(target.0, height)?;
                        }
                    }
                    _ => {}
                },
                FlowControl::Return | FlowControl::Throw => break,
                FlowControl::Call if instruction.opcode == OpCode::Jmp => break,
                FlowControl::Next | FlowControl::Call | FlowControl::Break | FlowControl::Meta => {}
            }
            index += 1;
        }
    }
    Ok(Walk { heights, max })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::il::Label;
    use crate::dotnet::signature::TypeSig;

    fn body(instructions: Vec<Instruction>) -> MethodBody {
        MethodBody {
            instructions,
            ..Default::default()
        }
    }

    #[test]
    fn merging_paths_agree() {
        // a ? 1 : 2
        let code = body(vec![
            Instruction::ldarg(0),
            Instruction::branch(OpCode::Brfalse, Label(4)),
            Instruction::ldc_i4(1),
            Instruction::br(Label(5)),
            Instruction::ldc_i4(2),
            Instruction::ret(),
        ]);
        assert_eq!(
            stack_heights(&code, true).unwrap(),
            [Some(0), Some(1), Some(0), Some(1), Some(0), Some(1)]
        );
    }

    #[test]
    fn mismatched_merge_is_an_error_but_max_stack_still_computes() {
        let code = body(vec![
            Instruction::ldarg(0),
            Instruction::branch(OpCode::Brtrue, Label(3)),
            Instruction::ldc_i4(1),
            Instruction::ret(),
        ]);
        assert_eq!(
            stack_heights(&code, true),
            Err(StackError::HeightMismatch {
                instruction: 3,
                recorded: 1,
                incoming: 0,
            })
        );
        assert_eq!(
            compute_max_stack(&code.instructions, &code.exception_handlers, true).unwrap(),
            1
        );
    }

    #[test]
    fn unreachable_code_has_no_height() {
        let code = body(vec![
            Instruction::ret(),
            Instruction::simple(OpCode::Pop),
            Instruction::ret(),
        ]);
        assert_eq!(stack_heights(&code, false).unwrap(), [Some(0), None, None]);
    }

    #[test]
    fn jmp_ends_the_path() {
        let code = body(vec![
            Instruction::new(OpCode::Jmp, Operand::None),
            Instruction::simple(OpCode::Pop),
        ]);
        assert_eq!(stack_heights(&code, false).unwrap(), [Some(0), None]);
    }

    #[test]
    fn finally_starts_empty() {
        let code = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(1),
                Instruction::simple(OpCode::Pop),
                Instruction::new(OpCode::Leave, Operand::Target(Label(4))),
                Instruction::simple(OpCode::Endfinally),
                Instruction::ret(),
            ],
            exception_handlers: vec![ExceptionHandler {
                kind: HandlerKind::Finally,
                try_start: Label(0),
                try_end: Label(3),
                handler_start: Label(3),
                handler_end: Label(4),
            }],
            ..Default::default()
        };
        assert_eq!(
            stack_heights(&code, false).unwrap(),
            [Some(0), Some(1), Some(0), Some(0), Some(0)]
        );
    }

    #[test]
    fn catch_and_filter_start_with_the_exception() {
        let code = MethodBody {
            instructions: vec![
                Instruction::new(OpCode::Leave, Operand::Target(Label(6))),
                // filter: pop the exception, accept
                Instruction::simple(OpCode::Pop),
                Instruction::ldc_i4(1),
                Instruction::simple(OpCode::Endfilter),
                // handler: pop the exception, leave
                Instruction::simple(OpCode::Pop),
                Instruction::new(OpCode::Leave, Operand::Target(Label(6))),
                Instruction::ret(),
            ],
            exception_handlers: vec![ExceptionHandler {
                kind: HandlerKind::Filter(Label(1)),
                try_start: Label(0),
                try_end: Label(1),
                handler_start: Label(4),
                handler_end: Label(6),
            }],
            ..Default::default()
        };
        assert_eq!(
            stack_heights(&code, false).unwrap(),
            [
                Some(0),
                Some(1),
                Some(0),
                Some(1),
                Some(1),
                Some(0),
                Some(0)
            ]
        );
    }

    #[test]
    fn out_of_range_targets_are_errors() {
        let code = body(vec![Instruction::br(Label(9))]);
        assert_eq!(
            stack_heights(&code, false),
            Err(StackError::BranchOutOfRange {
                instruction: 0,
                target: 9
            })
        );
        let mut code = body(vec![Instruction::ret()]);
        code.exception_handlers.push(ExceptionHandler {
            kind: HandlerKind::Finally,
            try_start: Label(0),
            try_end: Label(1),
            handler_start: Label(7),
            handler_end: Label(8),
        });
        assert_eq!(
            stack_heights(&code, false),
            Err(StackError::HandlerOutOfRange {
                handler: 0,
                label: 7
            })
        );
    }

    #[test]
    fn calli_pops_its_arguments_and_the_pointer() {
        let sig = MethodSig::native(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]);
        let code = body(vec![
            Instruction::ldc_i4(1),
            Instruction::ldc_i4(2),
            Instruction::ldc_i4(3),
            Instruction::new(OpCode::Calli, Operand::Sig(Box::new(sig))),
            Instruction::ret(),
        ]);
        assert_eq!(stack_heights(&code, true).unwrap()[4], Some(1));
    }
}
