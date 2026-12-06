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
        Value::Unknown => return None,
    })
}

/// Inlines calls to side-effect-free static methods whose body the emulator can
/// fully evaluate from the given arguments.
///
/// "Side-effect-free" is enforced structurally: the body must consist only of
/// value-computing opcodes (loads, locals, arithmetic, conversions, comparisons,
/// `ldstr`, `ret`) — no calls, no field/array/memory access, no branches. That
/// makes linear emulation of the body a faithful evaluation and inlining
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
        let body = method.body.as_ref()?;
        if !body.instructions.iter().all(|i| is_pure_opcode(i.opcode)) {
            return None;
        }
        let mut e = Emulator::new(args.len(), body.locals.len());
        for (i, a) in args.iter().enumerate() {
            e.set_arg(i, a.clone());
        }
        for insn in &body.instructions {
            if insn.opcode == OpCode::Ret {
                let v = e.peek();
                return v.is_known().then_some(v);
            }
            e.emulate(insn);
        }
        None
    }
}

/// Whether `op` only computes a value (no side effects, no control flow other
/// than `ret`). The whitelist is deliberately conservative.
fn is_pure_opcode(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Nop | Dup
            | Pop
            | Ldnull
            | Ret
            | Ldc_I4_M1
            | Ldc_I4_0
            | Ldc_I4_1
            | Ldc_I4_2
            | Ldc_I4_3
            | Ldc_I4_4
            | Ldc_I4_5
            | Ldc_I4_6
            | Ldc_I4_7
            | Ldc_I4_8
            | Ldc_I4_S
            | Ldc_I4
            | Ldc_I8
            | Ldc_R4
            | Ldc_R8
            | Ldstr
            | Ldarg_0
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
            | Stloc_0
            | Stloc_1
            | Stloc_2
            | Stloc_3
            | Stloc
            | Stloc_S
            | Add
            | Sub
            | Mul
            | Div
            | Div_Un
            | Rem
            | Rem_Un
            | And
            | Or
            | Xor
            | Shl
            | Shr
            | Shr_Un
            | Neg
            | Not
            | Add_Ovf
            | Add_Ovf_Un
            | Sub_Ovf
            | Sub_Ovf_Un
            | Mul_Ovf
            | Mul_Ovf_Un
            | Conv_I1
            | Conv_U1
            | Conv_I2
            | Conv_U2
            | Conv_I4
            | Conv_U4
            | Conv_I8
            | Conv_U8
            | Conv_I
            | Conv_U
            | Conv_R4
            | Conv_R8
            | Conv_R_Un
            | Ceq
            | Cgt
            | Cgt_Un
            | Clt
            | Clt_Un
    )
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

    #[test]
    fn is_pure_rejects_calls_branches_and_stores() {
        assert!(is_pure_opcode(OpCode::Add));
        assert!(is_pure_opcode(OpCode::Ldstr));
        assert!(!is_pure_opcode(OpCode::Call));
        assert!(!is_pure_opcode(OpCode::Br));
        assert!(!is_pure_opcode(OpCode::Stfld));
    }
}
