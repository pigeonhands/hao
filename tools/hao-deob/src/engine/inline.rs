//! Call-result inlining: replace a call whose result is statically known with a
//! load of that constant.
//!
//! When every argument to a call is known ([`crate::engine::emul`]) and a [`CallResolver`]
//! recognizes the callee as a pure function, the call is replaced in place by
//! `pop`s that discard the (now dead) arguments followed by a load of the result.
//! This is the seam the constant/string decrypters plug into: a protector-specific
//! resolver reproduces the decryption, and this pass does the rewriting.

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};

use crate::engine::blocks::Blocks;
use crate::engine::emul::Emulator;
use crate::engine::interp;
use crate::engine::value::Value;

/// Resolves the constant a recognized pure call returns, given its (all known)
/// arguments in parameter order (`this` first for instance methods).
pub trait CallResolver {
    /// The value the call yields, or `None` if the callee isn't recognized.
    fn resolve(&self, callee: &MemberToken, args: &[Value]) -> Option<Value>;
}

/// Inlines every resolvable call in `blocks`. Returns whether anything changed.
pub fn inline_calls(blocks: &mut Blocks, resolver: &dyn CallResolver) -> bool {
    let num_locals = blocks.locals.len();
    let mut changed = false;
    for id in blocks.block_ids() {
        let block = blocks.block_mut(id);
        let mut e = Emulator::new(0, num_locals);
        let mut out = Vec::with_capacity(block.instructions.len());
        let mut block_changed = false;
        for insn in &block.instructions {
            if matches!(insn.opcode, OpCode::Call | OpCode::Callvirt) {
                if let Some((argc, result)) = try_resolve(&e, insn, resolver) {
                    if let Some(load) = result.load_instruction() {
                        // Discard the computed arguments, then push the constant.
                        for _ in 0..argc {
                            out.push(Instruction::simple(OpCode::Pop));
                            e.pop();
                        }
                        out.push(load);
                        e.push(result);
                        block_changed = true;
                        changed = true;
                        continue;
                    }
                }
            }
            e.emulate(insn);
            out.push(insn.clone());
        }
        if block_changed {
            block.instructions = out;
        }
    }
    changed
}

/// If `insn` is a call with all-known arguments that `resolver` recognizes,
/// returns the argument count and the resolved value.
fn try_resolve(
    e: &Emulator,
    insn: &Instruction,
    resolver: &dyn CallResolver,
) -> Option<(usize, Value)> {
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let argc = insn.arg_count()?;
    if e.stack.len() < argc {
        return None;
    }
    let args = &e.stack[e.stack.len() - argc..];
    if !args.iter().all(Value::is_known) {
        return None;
    }
    let result = resolver.resolve(token, args)?;
    Some((argc, result))
}

/// Inlines calls to side-effect-free static methods whose body the
/// [interpreter](crate::engine::interp) can fully evaluate from the given
/// arguments — including methods with branches and (bounded) loops, as numeric
/// constant decoders use.
///
/// The body runs in strict purity mode ([`interp::eval_pure`]): a run that
/// reaches a call with an effect (console output, …), an environment reader
/// (`Environment.ProcessorCount`, the clock, …), an unmodeled BCL call or a
/// P/Invoke yields nothing, so a call is only replaced by a value that is a
/// function of its arguments alone.
#[derive(Default)]
pub struct PureMethodResolver;

impl CallResolver for PureMethodResolver {
    fn resolve(&self, callee: &MemberToken, args: &[Value]) -> Option<Value> {
        let MemberToken::Method(method) = callee else {
            return None;
        };
        let method = method.get();
        if !method.is_static() {
            return None;
        }
        interp::eval_pure(method.body.as_ref()?, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::OpCode;

    #[test]
    fn load_instruction_covers_scalars() {
        // ldc_i4(7) picks a short form; the exact opcode just has to be a load.
        assert!(Value::I32(7).load_instruction().is_some());
        assert_eq!(
            Value::Str("x".into()).load_instruction().unwrap().opcode,
            OpCode::Ldstr
        );
        assert!(Value::Unknown.load_instruction().is_none());
    }
}
