//! Call-result inlining: replace a call whose result is statically known with a
//! load of that constant.
//!
//! When every argument to a call is known ([`crate::engine::emul`]) and a [`CallResolver`]
//! recognizes the callee as a pure function, the call is replaced in place by
//! `pop`s that discard the (now dead) arguments followed by a load of the result.
//! This is de4dot's `MethodReturnValueInliner`/`StringInliner` mechanism, and the
//! seam the ConfuserEx constant/string decrypters plug into: a protector-specific
//! resolver reproduces the decryption, and this pass does the rewriting.

use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};

use crate::engine::blocks::Blocks;
use crate::engine::emul::{Emulator, Value};
use crate::engine::interp;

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
    for block in &mut blocks.blocks {
        let mut e = Emulator::new(0, num_locals);
        let mut out = Vec::with_capacity(block.instructions.len());
        let mut block_changed = false;
        for insn in &block.instructions {
            if matches!(insn.opcode, OpCode::Call | OpCode::Callvirt) {
                if let Some((argc, result)) = try_resolve(&e, insn, resolver) {
                    if let Some(load) = load_value(&result) {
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
    let sig = token.method_sig()?;
    let argc = sig.params.len() + usize::from(sig.has_this());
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

/// An instruction that loads `value` onto the stack, if one exists.
fn load_value(value: &Value) -> Option<Instruction> {
    Some(match value {
        Value::Str(s) => Instruction::ldstr(s.clone()),
        Value::I32(n) => Instruction::ldc_i4(*n),
        Value::I64(n) => Instruction::new(OpCode::Ldc_I8, Operand::Int64(*n)),
        Value::F64(n) => Instruction::new(OpCode::Ldc_R8, Operand::Float64(*n)),
        Value::Null => Instruction::simple(OpCode::Ldnull),
        // An array (or an unknown) can't be rematerialized as a single load.
        Value::Array(_) | Value::Unknown => return None,
    })
}

/// Inlines calls to side-effect-free static methods whose body the
/// [interpreter](crate::engine::interp) can fully evaluate from the given
/// arguments — including methods with branches and (bounded) loops, as numeric
/// constant decoders use.
///
/// Side-effect freedom is enforced by [`interp::is_interpretable`]: no calls,
/// field/array access or exception handling, so inlining the returned value is
/// semantics-preserving.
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
        interp::eval(method.body.as_ref()?, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::OpCode;

    #[test]
    fn load_value_covers_scalars() {
        // ldc_i4(7) picks a short form; the exact opcode just has to be a load.
        assert!(load_value(&Value::I32(7)).is_some());
        assert_eq!(
            load_value(&Value::Str("x".into())).unwrap().opcode,
            OpCode::Ldstr
        );
        assert!(load_value(&Value::Unknown).is_none());
    }
}
