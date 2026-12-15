//! The arithmetic protection: integer constant mutation.
//!
//! Each 32-bit integer load (`ldc.i4` and its short forms) is replaced with an
//! equal arithmetic expression that computes the same value, so the literal no
//! longer appears in the IL: a reader (or a scanner) sees arithmetic rather than
//! the constant.
//!
//! The current masking is a single `ldc (V ^ K); ldc K; xor` for a random `K`
//! (`(V ^ K) ^ K == V`). That one fixed identity is weak — a follow-up
//! strengthens this into a randomized family of value-preserving identities. The
//! strength of the mutation is chosen on its own merits, never with regard to
//! what any deobfuscator can fold back.

use hao::dotnet::il::{Const, Instruction, OpCode};

use crate::pipeline::{Context, Protection};
use crate::Result;

/// Integer constant-to-expression mutation (see [module docs](self)).
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Arithmetic {}

impl Arithmetic {
    /// An arithmetic protection with default settings.
    pub fn new() -> Self {
        Self {}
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
            // Descending, so an insertion never shifts an index still to process
            // (and never revisits the `ldc`s this protection just emitted).
            for i in (0..body.instructions.len()).rev() {
                if let Some(Const::I4(value)) = body.instructions[i].const_value() {
                    let key = rng.next_u32() as i32;
                    body.instructions[i] = Instruction::ldc_i4(value ^ key);
                    body.insert(
                        i + 1,
                        [Instruction::ldc_i4(key), Instruction::simple(OpCode::Xor)],
                    );
                    mutated += 1;
                }
            }
        }
        cx.report_count(mutated, "constants mutated");
        Ok(())
    }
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
        // The literal is gone, replaced by `ldc (1337^k); ldc k; xor`.
        assert!(!holds_i4(&module, 1337), "literal should be mutated away");
        assert!(has_opcode(&module, OpCode::Xor), "mutation emits an xor");
    }
}
