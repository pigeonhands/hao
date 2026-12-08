//! Mixed Boolean-Arithmetic (MBA) substitution.
//!
//! Replaces a primitive binary operation with an equal mixed bitwise/arithmetic
//! expression. All identities hold in two's-complement mod 2ⁿ, so they are valid
//! on IL `int`/`long` without range checks:
//!
//! ```text
//!   a + b  =  (a ^ b) + 2*(a & b)
//!   a - b  =  a + ~b + 1
//!   a ^ b  =  (a | b) - (a & b)
//!   a & b  =  (a | b) - (a ^ b)
//!   a | b  =  (a & b) + (a ^ b)
//! ```
//!
//! For the four that need each operand twice, the operation is substituted only
//! when both operands are *pure loads* (`ldarg`/`ldloc`/`ldc.i4`) that can be
//! re-emitted with no side effects; `-` needs each operand once, so it applies
//! anywhere. hao-deob reverses these with a reverse-codebook peephole (the exact
//! identities here), after which constant folding finishes any now-constant
//! result.
//!
//! Refs: Zhou et al. (WISA'07); OLLVM instruction substitution; the identities are
//! the standard carry/borrow forms (Warren, *Hacker's Delight*).

use hao::dotnet::il::{Instruction, OpCode};

use crate::pipeline::{Context, Protection};
use crate::Result;

/// MBA operation substitution (see [module docs](self)).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Mba {}

impl Mba {
    /// An MBA protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

impl Protection for Mba {
    fn name(&self) -> &str {
        "mba"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let _ = cx.rng.stream(self.name()); // reserved for future template choice
        let mut substituted = 0usize;
        for method in cx.target_methods() {
            let mut md = method.get_mut();
            let Some(body) = md.body.as_mut() else {
                continue;
            };
            // Descending so an insertion never shifts an index still to process,
            // and the expanded ops (inserted above `i`) are never revisited.
            for i in (0..body.instructions.len()).rev() {
                let op = body.instructions[i].opcode;
                match op {
                    // `a - b = a + ~b + 1`; operands stay on the stack (used once).
                    OpCode::Sub => {
                        body.instructions[i] = Instruction::simple(OpCode::Not);
                        body.insert(
                            i + 1,
                            [
                                Instruction::simple(OpCode::Add),
                                Instruction::ldc_i4(1),
                                Instruction::simple(OpCode::Add),
                            ],
                        );
                        substituted += 1;
                    }
                    OpCode::Add | OpCode::Or | OpCode::And | OpCode::Xor
                        if i >= 2
                            && is_pure_load(body.instructions[i - 2].opcode)
                            && is_pure_load(body.instructions[i - 1].opcode) =>
                    {
                        let a = body.instructions[i - 2].clone();
                        let b = body.instructions[i - 1].clone();
                        let (first, tail) = expand(op, a, b);
                        body.instructions[i] = first;
                        body.insert(i + 1, tail);
                        substituted += 1;
                    }
                    _ => {}
                }
            }
        }
        cx.report_count(substituted, "ops MBA-substituted");
        Ok(())
    }
}

/// The expansion for `a <op> b` where `a`/`b` are on the stack: the first sub-op
/// consumes them; the tail re-emits the (pure-load) operands as needed. Returns
/// `(instruction replacing the op, instructions inserted after it)`.
fn expand(op: OpCode, a: Instruction, b: Instruction) -> (Instruction, Vec<Instruction>) {
    let s = Instruction::simple;
    match op {
        // (a ^ b) + 2*(a & b)
        OpCode::Add => (
            s(OpCode::Xor),
            vec![
                a,
                b,
                s(OpCode::And),
                Instruction::ldc_i4(2),
                s(OpCode::Mul),
                s(OpCode::Add),
            ],
        ),
        // (a & b) + (a ^ b)
        OpCode::Or => (s(OpCode::And), vec![a, b, s(OpCode::Xor), s(OpCode::Add)]),
        // (a | b) - (a ^ b)
        OpCode::And => (s(OpCode::Or), vec![a, b, s(OpCode::Xor), s(OpCode::Sub)]),
        // (a | b) - (a & b)
        OpCode::Xor => (s(OpCode::Or), vec![a, b, s(OpCode::And), s(OpCode::Sub)]),
        _ => unreachable!("expand called with a non-substituted op"),
    }
}

/// Whether `op` is a side-effect-free, idempotent value load, so it can be
/// re-emitted to duplicate an operand.
fn is_pure_load(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Ldarg_0
            | Ldarg_1
            | Ldarg_2
            | Ldarg_3
            | Ldarg
            | Ldarg_S
            | Ldloc_0
            | Ldloc_1
            | Ldloc_2
            | Ldloc_3
            | Ldloc
            | Ldloc_S
            | Ldc_I4
            | Ldc_I4_S
            | Ldc_I4_0
            | Ldc_I4_1
            | Ldc_I4_2
            | Ldc_I4_3
            | Ldc_I4_4
            | Ldc_I4_5
            | Ldc_I4_6
            | Ldc_I4_7
            | Ldc_I4_8
            | Ldc_I4_M1
    )
}

#[cfg(test)]
mod tests {
    use super::{Mba, Protection};
    use crate::pipeline::{Context, NoProgress};
    use hao::dotnet::il::OpCode;
    use hao::prelude::*;

    /// `static int Add(int a, int b) => a + b;`
    fn module_with_add() -> Module {
        let mut module = Module::new("Mba", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Mba", "Holder").unwrap();
        holder.add_method(
            Method::public_static(
                "Add",
                MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0);
                e.ldarg(1);
                e.op(OpCode::Add);
                e.ret();
            })),
        );
        module
    }

    #[test]
    fn substitutes_add() {
        let mut module = module_with_add();
        let mut progress = NoProgress;
        let mut cx = Context::new(&mut module, 1, &mut progress);
        Mba::new().run(&mut cx).unwrap();
        let add = module
            .all_methods()
            .into_iter()
            .find(|m| m.get().name == "Add")
            .unwrap();
        let body = add.get().body.clone().unwrap();
        // `a + b` became `(a^b) + 2*(a&b)`: xor/and/mul now present.
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Xor));
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::And));
        assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Mul));
    }
}
