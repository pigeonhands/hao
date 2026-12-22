//! The arithmetic protection: integer constant mutation.
//!
//! Each 32-bit integer load (`ldc.i4` and its short forms) is replaced with a
//! randomized chain of value-preserving integer operations that computes the
//! same value, so the literal no longer appears in the IL. Each site gets a
//! fresh chain: a random base literal followed by a random-length run of
//! `add`/`sub`/`xor` steps against random literals, every step inverted so the
//! chain evaluates back to the original constant under unchecked 32-bit wrapping
//! (matching .NET `int` arithmetic, where `add`/`sub` do not overflow-check).
//!
//! Randomizing the op mix and depth per site defeats fixed reverse-codebook /
//! peephole matchers and hurts readability. An analyzer that actually evaluates
//! the (all-constant) chain still recovers the value — that is expected; the
//! strength is chosen on its own merits, never with regard to what any
//! deobfuscator can fold back.

use hao::dotnet::il::{Const, Instruction, OpCode};

use crate::pipeline::{Context, Protection};
use crate::rng::Random;
use crate::Result;

/// The chain carries 1..=`MAX_DEPTH` `add`/`sub`/`xor` steps on top of the base
/// literal, so the original constant never survives and the shape varies.
const MAX_DEPTH: u32 = 4;

/// Integer constant-to-expression mutation (see [module docs](self)).
#[derive(Debug, Clone)]
#[non_exhaustive]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Arithmetic {
    max_depth: u32,
}

impl Default for Arithmetic {
    fn default() -> Self {
        Self {
            max_depth: MAX_DEPTH,
        }
    }
}

impl Arithmetic {
    /// An arithmetic protection with default settings (chains of up to four
    /// steps per constant).
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the ceiling on how many `add`/`sub`/`xor` steps each mutated constant
    /// carries (clamped to at least 1; default 4). A larger ceiling means
    /// longer, costlier chains.
    pub fn max_depth(mut self, depth: u32) -> Self {
        self.max_depth = depth.max(1);
        self
    }
}

impl Protection for Arithmetic {
    fn name(&self) -> &str {
        "arithmetic"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut rng = cx.rng.stream(self.name());
        let mut mutated = 0usize;
        for method in cx.target_methods() {
            let mut md = method.get_mut();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            // Collect every replacement against the original indices and rebuild
            // the body once. Descending, so the per-site chains are drawn from
            // the RNG in the same order a per-insert loop would.
            body.edit(|editor| {
                for i in (0..editor.instructions().len()).rev() {
                    if let Some(Const::I4(value)) = editor.instructions()[i].const_value() {
                        let seq = mutate_constant_with_depth(&mut rng, value, self.max_depth);
                        editor.replace(i, seq);
                        mutated += 1;
                    }
                }
            });
        }
        cx.report_count(mutated, "constants mutated");
        Ok(())
    }
}

/// Build a value-preserving instruction chain that pushes `value`.
///
/// Returns `ldc base; (ldc k; op)+` where each `op` (`add`/`sub`/`xor`) is
/// inverted so the sequence evaluates back to `value` under unchecked 32-bit
/// wrapping. Always at least one step, so the literal never survives verbatim.
///
/// Shared with the [`compressor`](super::compressor), which uses it to emit its
/// decrypt key without a single plaintext `ldc.i4`.
///
/// Uses the default chain-length ceiling; [`mutate_constant_with_depth`] takes
/// an explicit one.
#[cfg(any(feature = "compressor", test))]
pub(crate) fn mutate_constant(rng: &mut Random, value: i32) -> Vec<Instruction> {
    mutate_constant_with_depth(rng, value, MAX_DEPTH)
}

/// [`mutate_constant`] with the chain-length ceiling given explicitly: the chain
/// carries `1..=max_depth` inverted steps (clamped so there is always at least
/// one). A larger ceiling means a longer, costlier obfuscation.
pub(crate) fn mutate_constant_with_depth(
    rng: &mut Random,
    value: i32,
    max_depth: u32,
) -> Vec<Instruction> {
    let depth = 1 + rng.below(max_depth.max(1));
    // Peel steps off the outside, tracking the value the remaining prefix must
    // still produce; `acc` ends as the base literal to load first.
    let mut acc = value;
    let mut steps: Vec<(OpCode, i32)> = Vec::with_capacity(depth as usize);
    for _ in 0..depth {
        let k = rng.next_u32() as i32;
        let (op, prev) = match rng.below(3) {
            0 => (OpCode::Add, acc.wrapping_sub(k)), // prev + k == acc
            1 => (OpCode::Sub, acc.wrapping_add(k)), // prev - k == acc
            _ => (OpCode::Xor, acc ^ k),             // prev ^ k == acc
        };
        steps.push((op, k));
        acc = prev;
    }
    let mut out = Vec::with_capacity(1 + steps.len() * 2);
    out.push(Instruction::ldc_i4(acc));
    for (op, k) in steps.into_iter().rev() {
        out.push(Instruction::ldc_i4(k));
        out.push(Instruction::simple(op));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::Arithmetic;
    use crate::pipeline::{Context, NoProgress, Protection};
    use hao::dotnet::il::{Const, OpCode};
    use hao::prelude::*;

    /// `static int Get() => 1337;`
    fn module_with_constant() -> Module {
        let mut module = Module::new("Arith", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Arith", "Holder").unwrap();
        holder.add_method(
            Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    e.ldc_i4(1337);
                    e.ret();
                }),
            ),
        );
        module
    }

    fn holds_i4(module: &Module, value: i32) -> bool {
        module.all_methods().iter().any(|m| {
            m.get().body.as_ref().is_some_and(|b| {
                b.instructions
                    .iter()
                    .any(|i| i.const_value() == Some(Const::I4(value)))
            })
        })
    }

    fn has_opcode(module: &Module, opcode: OpCode) -> bool {
        module.all_methods().iter().any(|m| {
            m.get()
                .body
                .as_ref()
                .is_some_and(|b| b.instructions.iter().any(|i| i.opcode == opcode))
        })
    }

    #[test]
    fn mutates_integer_literals() {
        let mut module = module_with_constant();
        assert!(holds_i4(&module, 1337));
        let mut progress = NoProgress;
        let mut cx = Context::new(&mut module, 1, &mut progress);
        Arithmetic::new().run(&mut cx).unwrap();
        // The literal is gone, replaced by a value-preserving arithmetic chain.
        assert!(!holds_i4(&module, 1337), "literal should be mutated away");
        assert!(
            has_opcode(&module, OpCode::Add)
                || has_opcode(&module, OpCode::Sub)
                || has_opcode(&module, OpCode::Xor),
            "mutation emits an add/sub/xor chain"
        );
    }

    /// Evaluate an emitted chain on a tiny stack (the only opcodes it can
    /// contain are `ldc.i4`, `add`, `sub`, `xor`).
    fn eval_chain(seq: &[hao::dotnet::il::Instruction]) -> i32 {
        let mut stack: Vec<i32> = Vec::new();
        for insn in seq {
            if let Some(Const::I4(v)) = insn.const_value() {
                stack.push(v);
            } else {
                let b = stack.pop().expect("rhs");
                let a = stack.pop().expect("lhs");
                stack.push(match insn.opcode {
                    OpCode::Add => a.wrapping_add(b),
                    OpCode::Sub => a.wrapping_sub(b),
                    OpCode::Xor => a ^ b,
                    other => panic!("unexpected opcode in chain: {other:?}"),
                });
            }
        }
        assert_eq!(stack.len(), 1, "chain leaves exactly one value");
        stack[0]
    }

    #[test]
    fn chain_is_value_preserving() {
        // The chain must reproduce the constant for a spread of values across
        // many random streams — correctness proven by evaluation, independent of
        // any deobfuscator.
        let mut rng = crate::rng::Random::new(0xC0FFEE);
        for value in [0i32, 1, -1, 1337, i32::MIN, i32::MAX, -0x4000_0001] {
            for _ in 0..500 {
                let seq = super::mutate_constant(&mut rng, value);
                assert!(seq.len() >= 3, "at least ldc; ldc; op");
                assert_eq!(eval_chain(&seq), value, "chain must reproduce {value}");
            }
        }
    }

    #[test]
    fn max_depth_bounds_the_chain_length() {
        let mut rng = crate::rng::Random::new(0x5EED);
        // depth 1 is deterministic: base ldc + exactly one (ldc; op) step.
        for _ in 0..100 {
            let seq = super::mutate_constant_with_depth(&mut rng, 4242, 1);
            assert_eq!(seq.len(), 3, "max_depth 1 is a single-step chain");
            assert_eq!(eval_chain(&seq), 4242);
        }
        // Larger ceilings allow longer chains but still stay in bounds and
        // value-preserving. A chain of `d` steps is `1 + 2*d` instructions.
        for max_depth in [2u32, 8, 32] {
            for _ in 0..200 {
                let seq = super::mutate_constant_with_depth(&mut rng, -99, max_depth);
                let steps = (seq.len() - 1) / 2;
                assert!(
                    (1..=max_depth as usize).contains(&steps),
                    "steps {steps} within 1..={max_depth}"
                );
                assert_eq!(seq.len(), 1 + 2 * steps, "ldc base then (ldc; op) per step");
                assert_eq!(eval_chain(&seq), -99);
            }
        }
    }
}
