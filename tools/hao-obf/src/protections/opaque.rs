//! The opaque-predicates protection.
//!
//! Each eligible method is prefixed with an always-taken predicate that guards
//! the real entry, with a dead junk block on the never-taken edge. The predicate
//! is built on a *runtime* integer — `System.Environment.ProcessorCount`, a BCL
//! call a static analyzer cannot evaluate — so it does not fold to a constant:
//!
//! ```text
//!   call int32 Environment::get_ProcessorCount()  ; x, opaque to analysis
//!   ldc.i4 1
//!   or              ; x | 1 is always non-zero (odd) -> the branch is always taken
//!   brtrue  L       ; L = the original first instruction
//!   ldc.i4 <junk>   ; dead: the predicate is always true
//!   pop
//! L: <original code>
//! ```
//!
//! A distinct predicate **form** is chosen per site from a small catalogue (see
//! `Form`): some always-true (`brtrue` taken), some always-false (`brfalse`
//! taken). Every form is a *value-agnostic* identity — it holds for all 32-bit
//! `x` under two's-complement wrapping (`x | 1` is odd; `x*(x+1)` and `x*x + x`
//! are even) — so the branch is invariant at runtime regardless of the actual
//! processor count, yet it reads as data-dependent and cannot be constant-folded
//! (the value comes from an un-evaluable call, not a literal). Methods with
//! exception handlers are skipped — the guard would branch into a protected
//! region, which is invalid IL.

use hao::dotnet::il::{Instruction, Label, MemberToken, OpCode, Operand};
use hao::prelude::well_known::EnvironmentMethod;

use crate::pipeline::{Context, Protection};
use crate::rng::Random;
use crate::Result;

/// One always-taken predicate shape, built on a runtime integer `x` (the result
/// of `call`ing a BCL method). Every form is a *value-agnostic* identity over
/// 32-bit `x`: the `brtrue` forms push a provably-non-zero value, the `brfalse`
/// forms a provably-zero one, for *every* `x` — so the branch is invariant.
/// Constant folding can't decide it, since `x` is only known at run time;
/// reasoning about the lowest bit alone can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// `x | 1` is odd, hence non-zero -> `brtrue`.
    OrOdd,
    /// `x * (x + 1)` is even (consecutive integers) -> `& 1 == 0` -> `brfalse`.
    ConsecutiveEven,
    /// `x*x + x` is even -> `& 1 == 0` -> `brfalse`.
    SquareEven,
}

impl Form {
    /// The forms, indexed by [`Random::below`].
    const ALL: [Form; 3] = [Form::OrOdd, Form::ConsecutiveEven, Form::SquareEven];

    /// Builds this form's guard prologue: push the runtime value with `call x`,
    /// compute the invariant predicate, then branch past a dead junk block to the
    /// first original instruction, which — after the prologue is prepended —
    /// sits at index `prologue.len()`.
    fn prologue(self, x: &MemberToken, junk: i32) -> Vec<Instruction> {
        let s = |op| Instruction::simple(op);
        let call = || Instruction::call(x.clone());
        let one = || Instruction::ldc_i4(1);
        let (mut instrs, branch_op) = match self {
            // x | 1
            Form::OrOdd => (vec![call(), one(), s(OpCode::Or)], OpCode::Brtrue),
            // (x * (x + 1)) & 1
            Form::ConsecutiveEven => (
                vec![
                    call(),
                    s(OpCode::Dup),
                    one(),
                    s(OpCode::Add),
                    s(OpCode::Mul),
                    one(),
                    s(OpCode::And),
                ],
                OpCode::Brfalse,
            ),
            // (x*x + x) & 1
            Form::SquareEven => (
                vec![
                    call(),
                    s(OpCode::Dup),
                    s(OpCode::Dup),
                    s(OpCode::Mul),
                    s(OpCode::Add),
                    one(),
                    s(OpCode::And),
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

/// Picks a form and builds its guard prologue over the runtime value `x`.
fn guard_prologue(rng: &mut Random, x: &MemberToken) -> Vec<Instruction> {
    let junk = rng.next_u32() as i32;
    let form = Form::ALL[rng.below(Form::ALL.len() as u32) as usize];
    form.prologue(x, junk)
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
        // Import a runtime int source once: `Environment.ProcessorCount` (>= 1),
        // a BCL call whose value a static analyzer cannot evaluate — so the
        // predicates built on it do not fold to a constant.
        let runtime_int = cx
            .module
            .import_well_known_method(EnvironmentMethod::GetProcessorCount)?;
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
            body.prefix(guard_prologue(&mut rng, &runtime_int));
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
    use hao::dotnet::il::{MemberToken, OpCode, Operand};
    use hao::prelude::well_known::EnvironmentMethod;
    use hao::prelude::*;

    /// A token for `Environment.ProcessorCount`, the runtime int source the
    /// prologues call. Imported into `module` so the token resolves.
    fn runtime_int(module: &mut Module) -> MemberToken {
        module
            .import_well_known_method(EnvironmentMethod::GetProcessorCount)
            .unwrap()
    }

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
        let mut module = module_with_method();
        let x = runtime_int(&mut module);
        for form in Form::ALL {
            let p = form.prologue(&x, 0x55);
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
    /// not a single fixed form.
    #[test]
    fn picks_a_variety_of_forms() {
        let mut module = module_with_method();
        let x = runtime_int(&mut module);
        let mut rng = Random::new(99);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..200 {
            // Signature of a prologue: the opcode sequence up to the branch.
            let p = super::guard_prologue(&mut rng, &x);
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
