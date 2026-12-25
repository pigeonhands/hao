//! Proving a branch condition from the lowest bit of a value alone.
//!
//! An opaque predicate built on a value only the running program knows
//! (`Environment.ProcessorCount`, an argument) can't be evaluated, but it is
//! still decided when it holds for *every* value. The usual ones are decided
//! by parity: `x | 1` is odd, so never zero, and `x * (x + 1)` and `x * x + x`
//! are even, so their lowest bit is always zero.
//!
//! In wrapping integer arithmetic the lowest bit of `+`, `-`, `*`, `&`, `|`,
//! `^`, `neg` and `not` depends only on the lowest bits of the operands,
//! whatever the width. So each value is tracked as a function of one unknown's
//! lowest bit, as the two results it has when that bit is 0 and 1, together
//! with whether all its higher bits are known to be zero. No value of the
//! unknown is assumed, and nothing is run.

use hao::dotnet::il::{Const, Instruction, OpCode};

/// What is known of one value on the stack.
#[derive(Debug, Clone, Copy)]
struct LowBit {
    /// The unknown the lowest bit is a function of; `None` for a constant.
    unknown: Option<usize>,
    /// The lowest bit when the unknown's lowest bit is 0, and when it is 1.
    bit: [bool; 2],
    /// Whether every bit above the lowest is known to be zero.
    is_single_bit: bool,
}

impl LowBit {
    fn constant(value: i64) -> Self {
        Self {
            unknown: None,
            bit: [value & 1 == 1; 2],
            is_single_bit: value == 0 || value == 1,
        }
    }

    /// Whether the value is non-zero, if that is the same for every value of
    /// its unknown.
    fn is_nonzero(self) -> Option<bool> {
        match self.bit {
            [true, true] => Some(true),
            [false, false] if self.is_single_bit => Some(false),
            [false, false] | [false, true] | [true, false] => None,
        }
    }
}

/// The values a block has pushed, as far as they are known.
#[derive(Default)]
struct Stack {
    values: Vec<LowBit>,
    unknowns: usize,
}

impl Stack {
    /// A value nothing is known of.
    fn fresh(&mut self) -> LowBit {
        self.unknowns += 1;
        LowBit {
            unknown: Some(self.unknowns),
            bit: [false, true],
            is_single_bit: false,
        }
    }

    /// The top value; one from before the block is unknown.
    fn pop(&mut self) -> LowBit {
        match self.values.pop() {
            Some(value) => value,
            None => self.fresh(),
        }
    }

    /// Replaces the top two values with a result whose lowest bit is `bit` of
    /// theirs, and which is a single bit when `is_single_bit` of theirs is.
    fn binary(&mut self, bit: fn(bool, bool) -> bool, is_single_bit: fn(bool, bool) -> bool) {
        let right = self.pop();
        let left = self.pop();
        let is_single_bit = is_single_bit(left.is_single_bit, right.is_single_bit);
        let result = match (left.unknown, right.unknown) {
            // A function of two unknowns is tracked as a new one.
            (Some(a), Some(b)) if a != b => LowBit {
                is_single_bit,
                ..self.fresh()
            },
            (left_unknown, right_unknown) => LowBit {
                unknown: left_unknown.or(right_unknown),
                bit: [
                    bit(left.bit[0], right.bit[0]),
                    bit(left.bit[1], right.bit[1]),
                ],
                is_single_bit,
            },
        };
        self.values.push(result);
    }

    fn execute(&mut self, insn: &Instruction) {
        match insn.opcode {
            OpCode::Dup => {
                let value = self.pop();
                self.values.extend([value, value]);
            }
            OpCode::Add | OpCode::Sub => self.binary(|a, b| a ^ b, |_, _| false),
            OpCode::Mul => self.binary(|a, b| a & b, |a, b| a && b),
            OpCode::And => self.binary(|a, b| a & b, |a, b| a || b),
            OpCode::Or => self.binary(|a, b| a | b, |a, b| a && b),
            OpCode::Xor => self.binary(|a, b| a ^ b, |a, b| a && b),
            OpCode::Neg => {
                let value = self.pop();
                self.values.push(LowBit {
                    is_single_bit: false,
                    ..value
                });
            }
            OpCode::Not => {
                let value = self.pop();
                self.values.push(LowBit {
                    bit: value.bit.map(|bit| !bit),
                    is_single_bit: false,
                    ..value
                });
            }
            _ => match insn.const_value() {
                Some(Const::I4(value)) => self.values.push(LowBit::constant(value.into())),
                Some(Const::I8(value)) => self.values.push(LowBit::constant(value)),
                // Any other instruction pushes values of its own.
                _ => {
                    let (popped, pushed) = insn.stack_delta(false);
                    for _ in 0..popped {
                        self.pop();
                    }
                    for _ in 0..pushed {
                        let value = self.fresh();
                        self.values.push(value);
                    }
                }
            },
        }
    }
}

/// Whether the value `code` leaves on top of the stack is non-zero, when its
/// lowest bit shows that it is, or isn't, whatever the values `code` reads.
/// `code` is straight-line: a block without its branch.
pub(crate) fn is_always_nonzero(code: &[Instruction]) -> Option<bool> {
    let mut stack = Stack::default();
    for insn in code {
        stack.execute(insn);
    }
    stack.values.last()?.is_nonzero()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;

    fn decided(build: impl FnOnce(&mut Emitter)) -> Option<bool> {
        is_always_nonzero(&Emitter::build(build).instructions)
    }

    #[test]
    fn an_odd_value_is_never_zero() {
        assert_eq!(
            decided(|e| {
                e.ldarg(0).ldc_i4(1).op(OpCode::Or);
            }),
            Some(true)
        );
        // 2x + 1
        assert_eq!(
            decided(|e| {
                e.ldarg(0).op(OpCode::Dup).op(OpCode::Add);
                e.ldc_i4(1).op(OpCode::Add);
            }),
            Some(true)
        );
    }

    #[test]
    fn the_product_of_consecutive_integers_is_even() {
        assert_eq!(
            decided(|e| {
                e.ldarg(0).op(OpCode::Dup).ldc_i4(1).op(OpCode::Add);
                e.op(OpCode::Mul).ldc_i4(1).op(OpCode::And);
            }),
            Some(false)
        );
        // x * x + x
        assert_eq!(
            decided(|e| {
                e.ldarg(0).op(OpCode::Dup).op(OpCode::Dup).op(OpCode::Mul);
                e.op(OpCode::Add).ldc_i4(1).op(OpCode::And);
            }),
            Some(false)
        );
    }

    #[test]
    fn what_depends_on_the_value_is_not_decided() {
        // x & 1
        assert_eq!(
            decided(|e| {
                e.ldarg(0).ldc_i4(1).op(OpCode::And);
            }),
            None
        );
        // Even, but not known to be zero: x * (x + 1).
        assert_eq!(
            decided(|e| {
                e.ldarg(0).op(OpCode::Dup).ldc_i4(1).op(OpCode::Add);
                e.op(OpCode::Mul);
            }),
            None
        );
        // Two different values: (x * (y + 1)) & 1.
        assert_eq!(
            decided(|e| {
                e.ldarg(0).ldarg(1).ldc_i4(1).op(OpCode::Add);
                e.op(OpCode::Mul).ldc_i4(1).op(OpCode::And);
            }),
            None
        );
        // A shift moves other bits into the lowest: (x | 1) >> 1.
        assert_eq!(
            decided(|e| {
                e.ldarg(0).ldc_i4(1).op(OpCode::Or);
                e.ldc_i4(1).op(OpCode::Shr);
            }),
            None
        );
        // Nothing pushed.
        assert_eq!(is_always_nonzero(&[]), None);
    }

    /// Every expression of three operations over `x` and small constants,
    /// compared with what it computes.
    #[test]
    fn what_is_decided_holds_for_every_value() {
        const OPERATIONS: [OpCode; 6] = [
            OpCode::Add,
            OpCode::Sub,
            OpCode::Mul,
            OpCode::And,
            OpCode::Or,
            OpCode::Xor,
        ];
        // An operand: x, or a constant.
        const OPERANDS: [Option<i32>; 5] = [None, Some(0), Some(1), Some(2), Some(-1)];
        let compute = |op: OpCode, a: i32, b: i32| match op {
            OpCode::Add => a.wrapping_add(b),
            OpCode::Sub => a.wrapping_sub(b),
            OpCode::Mul => a.wrapping_mul(b),
            OpCode::And => a & b,
            OpCode::Or => a | b,
            OpCode::Xor => a ^ b,
            other => unreachable!("{other:?}"),
        };
        let mut proven = 0;
        let choices = OPERATIONS.len() * OPERANDS.len();
        for case in 0..choices.pow(3) {
            let steps = [case, case / choices, case / choices / choices].map(|n| {
                let n = n % choices;
                (
                    OPERATIONS[n % OPERATIONS.len()],
                    OPERANDS[n / OPERATIONS.len()],
                )
            });
            let Some(claimed) = decided(|e| {
                e.ldarg(0);
                for (op, operand) in steps {
                    match operand {
                        Some(constant) => e.ldc_i4(constant),
                        None => e.ldarg(0),
                    };
                    e.op(op);
                }
            }) else {
                continue;
            };
            proven += 1;
            for x in [0, 1, 2, 3, 4, 7, -1, -2, i32::MAX, i32::MIN] {
                let value = steps
                    .iter()
                    .fold(x, |a, (op, operand)| compute(*op, a, operand.unwrap_or(x)));
                assert_eq!(value != 0, claimed, "{steps:?} at x = {x}");
            }
        }
        assert!(proven > 0);
    }
}
