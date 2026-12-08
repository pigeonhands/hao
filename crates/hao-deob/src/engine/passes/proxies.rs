//! Reverse of hao-obf's reference-proxy protection (and any equivalent thin
//! forwarder). hao-obf redirects a `call`/`callvirt target` through a generated
//! static forwarder whose whole body is `ldarg.0 … ldarg.(k-1); <op> target; ret`,
//! and rewrites the call site to `call forwarder`. We recognize that forwarder
//! shape, then rewrite every `call forwarder` back to the direct `<op> target`.
//!
//! Sound beyond hao-obf: a method that does nothing but forward its arguments to
//! one call is semantically equal to that call, so redirecting its callers is
//! behaviour-preserving (the forwarder itself is simply left unused).

use crate::engine::blocks::Blocks;
use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::Module;

/// Rewrites calls to thin forwarders back to the direct call they forward to.
/// Returns how many call sites were redirected.
pub fn inline_forwarders(module: &Module) -> usize {
    // Map each forwarder method to the (opcode, target) it forwards to.
    let forwarders: Vec<(Entry<Method>, OpCode, MemberToken)> = module
        .all_methods()
        .into_iter()
        .filter_map(|m| forwarder_target(&m).map(|(op, target)| (m, op, target)))
        .collect();
    if forwarders.is_empty() {
        return 0;
    }

    let mut inlined = 0usize;
    for method in module.all_methods() {
        method.edit_body(|body| {
            for insn in &mut body.instructions {
                if insn.opcode != OpCode::Call {
                    continue;
                }
                let Operand::Token(MemberToken::Method(callee)) = &insn.operand else {
                    continue;
                };
                if let Some((_, op, target)) = forwarders.iter().find(|(f, _, _)| f.ptr_eq(callee))
                {
                    insn.opcode = *op;
                    insn.operand = Operand::Token(target.clone());
                    inlined += 1;
                }
            }
        });
    }
    inlined
}

/// If `method` is a thin forwarder — static, body `ldarg.0 … ldarg.(n-1);
/// <call|callvirt> target; ret` over its `n` parameters — returns the inner
/// `(opcode, target)`. `None` otherwise.
///
/// Leading empty unconditional-jump blocks are skipped first: a folded
/// opaque-field guard leaves a `br`-chain in front of the real body (hao-obf
/// guards every method, proxies included), which would otherwise hide the thin
/// shape.
fn forwarder_target(method: &Entry<Method>) -> Option<(OpCode, MemberToken)> {
    let md = method.get();
    if !md.is_static() {
        return None;
    }
    let body = md.body.as_ref()?;
    let n = md.signature.params.len();

    let blocks = Blocks::from_body(body);
    let mut id = 0usize; // entry block
    for _ in 0..=blocks.blocks.len() {
        let block = blocks.blocks.get(id)?;
        if is_empty_forwarder(block) {
            id = block
                .fall_through
                .or_else(|| block.targets.first().copied())?;
        } else {
            return match_thin_forwarder(&block.instructions, n, method);
        }
    }
    None // cyclic forwarder chain — not a forwarder
}

/// A block that only forwards control: no real instructions, a single
/// unconditional successor (an empty fall-through, or just a `br`).
fn is_empty_forwarder(block: &crate::engine::blocks::Block) -> bool {
    match block.instructions.as_slice() {
        [] => block.fall_through.is_some() && block.targets.is_empty(),
        [only] => {
            matches!(only.opcode, OpCode::Br | OpCode::Br_S)
                && block.targets.len() == 1
                && block.fall_through.is_none()
        }
        _ => false,
    }
}

/// Matches `ldarg.0 … ldarg.(n-1); <call|callvirt> target; ret`, returning the
/// inner `(opcode, target)` (not a self-forward).
fn match_thin_forwarder(
    code: &[Instruction],
    n: usize,
    method: &Entry<Method>,
) -> Option<(OpCode, MemberToken)> {
    if code.len() != n + 2 || code[n + 1].opcode != OpCode::Ret {
        return None;
    }
    for (i, insn) in code.iter().take(n).enumerate() {
        if ldarg_index(insn) != Some(i as u16) {
            return None;
        }
    }
    let call = &code[n];
    if !matches!(call.opcode, OpCode::Call | OpCode::Callvirt) {
        return None;
    }
    let Operand::Token(target) = &call.operand else {
        return None;
    };
    if let MemberToken::Method(t) = target {
        if t.ptr_eq(method) {
            return None;
        }
    }
    Some((call.opcode, target.clone()))
}

/// The argument slot a `ldarg`/`ldarg.N` loads, if the instruction is one.
fn ldarg_index(insn: &hao::dotnet::il::Instruction) -> Option<u16> {
    Some(match (insn.opcode, &insn.operand) {
        (OpCode::Ldarg | OpCode::Ldarg_S, Operand::Arg(n)) => *n,
        (OpCode::Ldarg_0, _) => 0,
        (OpCode::Ldarg_1, _) => 1,
        (OpCode::Ldarg_2, _) => 2,
        (OpCode::Ldarg_3, _) => 3,
        _ => return None,
    })
}
