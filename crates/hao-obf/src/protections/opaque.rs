//! The opaque-predicates protection.
//!
//! Each eligible method is prefixed with an always-taken predicate that guards
//! the real entry, with a dead junk block on the never-taken edge, e.g.:
//!
//! ```text
//!   ldc.i4 a        ; a is random
//!   ldc.i4 1
//!   or              ; a | 1 is always non-zero (odd) -> the branch is always taken
//!   brtrue  L       ; L = the original first instruction
//!   ldc.i4 <junk>   ; dead: the predicate is always true
//!   pop
//! L: <original code>
//! ```
//!
//! Rather than always emitting that one shape, a distinct predicate **form** is
//! chosen per site from a small catalogue (see [`Form`]): some are always-true
//! (`brtrue` taken), some always-false (`brfalse` taken), each keyed by a random
//! constant so no two sites read identically. A reader (or a scanner) sees a
//! branch and an unreachable block. The predicate form is currently a simple
//! constant test that a constant-folding analysis can resolve; a follow-up
//! strengthens it into predicates with real runtime dependence that do not fold
//! trivially. Methods with exception handlers are skipped — the guard would
//! branch into a protected region, which is invalid IL.

use hao::dotnet::il::{Instruction, Label, OpCode, Operand};

use crate::pipeline::{Context, Protection};
use crate::rng::Random;
use crate::Result;

/// One always-taken predicate shape. Every form pushes a value whose sign/zero
/// status is known at build time, then branches past a dead junk block: the
/// true forms with `brtrue` (value non-zero), the false forms with `brfalse`
/// (value zero). All are provably constant for every 32-bit input, so they are
/// invariant at runtime yet look data-dependent to a reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// `a | 1` is odd, hence non-zero -> `brtrue`.
    OrOne,
    /// `a == a` is 1 -> `brtrue`.
    SelfEq,
    /// `a ^ a` is 0 -> `brfalse`.
    SelfXor,
    /// `a - a` is 0 -> `brfalse`.
    SelfSub,
}

impl Form {
    /// The forms, indexed by [`Random::below`].
    const ALL: [Form; 4] = [Form::OrOne, Form::SelfEq, Form::SelfXor, Form::SelfSub];

    /// Builds this form's guard prologue, keyed by random `a`/`junk`. The branch
    /// is always taken and targets the first original instruction, which — after
    /// the prologue is prepended — sits at index `prologue.len()`.
    fn prologue(self, a: i32, junk: i32) -> Vec<Instruction> {
        let dup = || Instruction::simple(OpCode::Dup);
        let (mut instrs, branch_op) = match self {
            Form::OrOne => (
                vec![
                    Instruction::ldc_i4(a),
                    Instruction::ldc_i4(1),
                    Instruction::simple(OpCode::Or),
                ],
                OpCode::Brtrue,
            ),
            Form::SelfEq => (
                vec![
                    Instruction::ldc_i4(a),
                    dup(),
                    Instruction::simple(OpCode::Ceq),
                ],
                OpCode::Brtrue,
            ),
            Form::SelfXor => (
                vec![
                    Instruction::ldc_i4(a),
                    dup(),
                    Instruction::simple(OpCode::Xor),
                ],
                OpCode::Brfalse,
            ),
            Form::SelfSub => (
                vec![
                    Instruction::ldc_i4(a),
                    dup(),
                    Instruction::simple(OpCode::Sub),
                ],
                OpCode::Brfalse,
            ),
        };
        let branch = instrs.len();
        instrs.push(Instruction::new(branch_op, Operand::Target(Label(0))));
        instrs.push(Instruction::ldc_i4(junk));
        instrs.push(Instruction::simple(OpCode::Pop));
        let target = instrs.len();
        if let Operand::Target(l) = &mut instrs[branch].operand {
            l.0 = target;
        }
        instrs
    }
}

/// Picks a form and builds its keyed guard prologue.
fn guard_prologue(rng: &mut Random) -> Vec<Instruction> {
    let a = rng.next_u32() as i32;
    let junk = rng.next_u32() as i32;
    let form = Form::ALL[rng.below(Form::ALL.len() as u32) as usize];
    form.prologue(a, junk)
}

/// Opaque-predicate injection (see [module docs](self)).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct OpaquePredicates {}

impl OpaquePredicates {
    /// An opaque-predicates protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for OpaquePredicates {
    fn name(&self) -> &str {
        "opaque-predicates"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut rng = cx.rng.stream(self.name());
        let mut inserted = 0usize;
        for method in cx.target_methods() {
            let mut md = method.get_mut();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            // Branching into a try region is invalid, and an empty body has no
            // entry to guard.
            if !body.exception_handlers.is_empty() || body.instructions.is_empty() {
                continue;
            }
            body.prefix(guard_prologue(&mut rng));
            inserted += 1;
        }
        cx.report_count(inserted, "opaque predicates inserted");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Form, OpaquePredicates};
    use crate::pipeline::{Context, NoProgress, Protection};
    use crate::rng::Random;
    use hao::dotnet::il::{OpCode, Operand};
    use hao::prelude::*;

    fn module_with_method() -> Module {
        let mut module = Module::new("Op", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Op", "Holder").unwrap();
        holder.add_method(
            Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    e.ldc_i4(42);
                    e.ret();
                }),
            ),
        );
        module
    }

    #[test]
    fn injects_a_guard_prologue() {
        let mut module = module_with_method();
        let before = method_len(&module);
        let mut progress = NoProgress;
        let mut cx = Context::new(&mut module, 1, &mut progress);
        OpaquePredicates::new().run(&mut cx).unwrap();
        assert!(method_len(&module) > before, "a guard prologue is injected");
        assert!(
            module
                .all_methods()
                .iter()
                .any(|m| m.get().body.as_ref().is_some_and(|b| b
                    .instructions
                    .iter()
                    .any(|i| matches!(i.opcode, OpCode::Brtrue | OpCode::Brfalse)))),
            "a guard branch should be injected"
        );
    }

    /// Every form's branch is always taken and jumps exactly past its own
    /// prologue (to the first original instruction).
    #[test]
    fn each_form_branches_past_its_prologue() {
        for form in Form::ALL {
            let p = form.prologue(0x1234_5678, 0x55);
            let branch = p
                .iter()
                .position(|i| matches!(i.opcode, OpCode::Brtrue | OpCode::Brfalse))
                .expect("a guard branch");
            let Operand::Target(target) = &p[branch].operand else {
                panic!("branch has a target operand");
            };
            assert_eq!(target.0, p.len(), "{form:?} jumps to first original instr");
        }
    }

    /// Across many sites more than one predicate shape is emitted (variety),
    /// not the single fixed form the pass used to always inject.
    #[test]
    fn picks_a_variety_of_forms() {
        let mut rng = Random::new(99);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..200 {
            // Signature of a prologue: the opcode sequence up to the branch.
            let p = super::guard_prologue(&mut rng);
            let shape: Vec<OpCode> = p.iter().map(|i| i.opcode).collect();
            seen.insert(shape);
        }
        assert!(
            seen.len() >= 3,
            "expected several distinct predicate shapes, saw {}",
            seen.len()
        );
    }

    fn method_len(module: &Module) -> usize {
        module
            .all_methods()
            .iter()
            .find(|m| m.get().name == "Get")
            .and_then(|m| m.get().body.as_ref().map(|b| b.instructions.len()))
            .unwrap()
    }
}
