//! The opaque-predicates protection.
//!
//! Each eligible method is prefixed with an always-true predicate that guards the
//! real entry, with a dead junk block on the never-taken edge:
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
//! A reader (or a scanner) sees a branch and an unreachable block; the predicate
//! is deliberately foldable, so hao-deob's control-flow simplification resolves
//! the branch and drops the junk. Methods with exception handlers are skipped —
//! the guard would branch into a protected region, which is invalid IL.

use hao::dotnet::il::{Instruction, Label, OpCode, Operand};

use crate::pipeline::{Context, Protection};
use crate::Result;

/// Length of the injected prologue; the original code begins at this index.
const PROLOGUE: usize = 6;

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
            let a = rng.next_u32() as i32;
            let junk = rng.next_u32() as i32;
            body.prefix([
                Instruction::ldc_i4(a),
                Instruction::ldc_i4(1),
                Instruction::simple(OpCode::Or),
                Instruction::new(OpCode::Brtrue, Operand::Target(Label(PROLOGUE))),
                Instruction::ldc_i4(junk),
                Instruction::simple(OpCode::Pop),
            ]);
            inserted += 1;
        }
        cx.report_count(inserted, "opaque predicates inserted");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::OpaquePredicates;
    use crate::pipeline::{Context, NoProgress, Protection};
    use hao::dotnet::il::OpCode;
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
        assert_eq!(method_len(&module), before + super::PROLOGUE);
        assert!(
            module.all_methods().iter().any(|m| m
                .get()
                .body
                .as_ref()
                .is_some_and(|b| b.instructions.iter().any(|i| i.opcode == OpCode::Brtrue))),
            "a guard branch should be injected"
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
