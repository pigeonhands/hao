use super::lift::leaf_of;
use super::normal_form::Leaf;
use super::*;
use hao::dotnet::il::Emitter;
use hao::dotnet::il::{Const, Instruction, OpCode};
use hao::dotnet::signature::TypeSig;

/// A compact, short-form-independent rendering of an instruction.
fn tok(insn: &Instruction) -> String {
    if let Some(leaf) = leaf_of(insn) {
        return match leaf {
            Leaf::Arg(n) => format!("arg{n}"),
            Leaf::Local(n) => format!("loc{n}"),
        };
    }
    if let Some(Const::I4(v)) = insn.const_value() {
        return format!("c{v}");
    }
    format!("{:?}", insn.opcode)
}

/// Builds a straight-line body, normalizes it, and returns the resulting
/// tokens (minus the trailing `ret`).
/// Arguments and locals are all `int32`.
fn simp(build: impl FnOnce(&mut Emitter)) -> Vec<String> {
    let body = Emitter::build(build);
    let mut blocks = Blocks::from_body(&body)
        .unwrap()
        .with_argument_types(vec![TypeSig::INT32; 4]);
    blocks.locals = vec![TypeSig::INT32; 4];
    simplify(&mut blocks);
    blocks
        .to_body()
        .instructions
        .iter()
        .filter(|i| i.opcode != OpCode::Ret)
        .map(tok)
        .collect()
}

#[test]
fn folds_mba_sum_identity() {
    // (a^b) + 2*(a&b) = a + b
    let out = simp(|e| {
        e.ldarg(0);
        e.ldarg(1);
        e.op(OpCode::Xor);
        e.ldarg(0);
        e.ldarg(1);
        e.op(OpCode::And);
        e.ldc_i4(2);
        e.op(OpCode::Mul);
        e.op(OpCode::Add);
        e.ret();
    });
    assert_eq!(out, ["arg0", "arg1", "Add"]);
}

#[test]
fn folds_or_and_xor_identities() {
    // (a&b) + (a^b) = a | b
    assert_eq!(
        simp(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::And);
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Xor);
            e.op(OpCode::Add);
            e.ret();
        }),
        ["arg0", "arg1", "Or"]
    );
    // (a|b) - (a^b) = a & b
    assert_eq!(
        simp(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Or);
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Xor);
            e.op(OpCode::Sub);
            e.ret();
        }),
        ["arg0", "arg1", "And"]
    );
    // (a|b) - (a&b) = a ^ b
    assert_eq!(
        simp(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Or);
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::And);
            e.op(OpCode::Sub);
            e.ret();
        }),
        ["arg0", "arg1", "Xor"]
    );
}

#[test]
fn folds_not_into_subtraction() {
    // a + ~b + 1 = a - b
    assert_eq!(
        simp(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Not);
            e.op(OpCode::Add);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.ret();
        }),
        ["arg0", "arg1", "Sub"]
    );
}

#[test]
fn cancels_and_collects_like_terms() {
    // x ^ x = 0
    assert_eq!(
        simp(|e| {
            e.ldloc(0);
            e.ldloc(0);
            e.op(OpCode::Xor);
            e.ret();
        }),
        ["c0"]
    );
    // x + x + x = 3*x
    assert_eq!(
        simp(|e| {
            e.ldloc(0);
            e.ldloc(0);
            e.op(OpCode::Add);
            e.ldloc(0);
            e.op(OpCode::Add);
            e.ret();
        }),
        ["loc0", "c3", "Mul"]
    );
}

#[test]
fn leaves_an_expression_that_would_not_shrink() {
    // b + a has a canonical form a + b of the same length.
    assert_eq!(
        simp(|e| {
            e.ldarg(1);
            e.ldarg(0);
            e.op(OpCode::Add);
            e.ret();
        }),
        ["arg1", "arg0", "Add"]
    );
}

#[test]
fn subtracts_rather_than_adding_a_negation() {
    // (a + b) - (b + b) = a - b, with the added term leading.
    assert_eq!(
        simp(|e| {
            e.ldarg(1);
            e.ldarg(0);
            e.op(OpCode::Add);
            e.ldarg(1);
            e.ldarg(1);
            e.op(OpCode::Add);
            e.op(OpCode::Sub);
            e.ret();
        }),
        ["arg0", "arg1", "Sub"]
    );
    // (b - a) - b + b = b - a: the first term in canonical order is the
    // subtracted one.
    assert_eq!(
        simp(|e| {
            e.ldarg(1);
            e.ldarg(0);
            e.op(OpCode::Sub);
            e.ldarg(1);
            e.op(OpCode::Sub);
            e.ldarg(1);
            e.op(OpCode::Add);
            e.ret();
        }),
        ["arg1", "arg0", "Sub"]
    );
}

#[test]
fn canonicalizes_operand_order() {
    // (b + a) - (a + b) cancels whatever the order of the operands.
    assert_eq!(
        simp(|e| {
            e.ldarg(1);
            e.ldarg(0);
            e.op(OpCode::Add);
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Add);
            e.op(OpCode::Sub);
            e.ret();
        }),
        ["c0"]
    );
}

#[test]
fn folds_all_constant_chain() {
    assert_eq!(
        simp(|e| {
            e.ldc_i4(20);
            e.ldc_i4(22);
            e.op(OpCode::Add);
            e.ret();
        }),
        ["c42"]
    );
}

#[test]
fn forwards_single_def_temps_to_coalesce_interleaved_mba() {
    // Interleaved form of `a + b`: each subterm spilled to a fresh temp, then
    // read back —  t0 = a ^ b;  t1 = a & b;  t0 + 2*t1.
    let out = simp(|e| {
        e.ldarg(0);
        e.ldarg(1);
        e.op(OpCode::Xor);
        e.stloc(0);
        e.ldarg(0);
        e.ldarg(1);
        e.op(OpCode::And);
        e.stloc(1);
        e.ldloc(0);
        e.ldloc(1);
        e.ldc_i4(2);
        e.op(OpCode::Mul);
        e.op(OpCode::Add);
        e.ret();
    });
    // The spill reads are forwarded symbolically and the expression coalesces
    // back to `a + b`. (The now-dead stores are left for cleanup/prune-locals.)
    assert!(
        !out.iter().any(|t| t == "loc0" || t == "loc1"),
        "spill reads forwarded away: {out:?}"
    );
    assert_eq!(
        &out[out.len() - 3..],
        ["arg0", "arg1", "Add"],
        "coalesced tail: {out:?}"
    );
}

#[test]
fn does_not_forward_self_referential_store() {
    // `t0 = t0 + 1` reads t0 *before* its (single) store, so t0 is not frozen
    // when the store is reached — forwarding it would be unsound, so the later
    // read must stay a real `ldloc`.
    let out = simp(|e| {
        e.ldloc(0);
        e.ldc_i4(1);
        e.op(OpCode::Add);
        e.stloc(0);
        e.ldloc(0);
        e.ret();
    });
    assert_eq!(out, ["loc0", "c1", "Add", "Stloc_0", "loc0"], "{out:?}");
}

#[test]
fn keeps_standalone_neg_and_not_clean() {
    // ~x stays ~x (not the linear -x-1), and -x stays neg.
    assert_eq!(
        simp(|e| {
            e.ldarg(0);
            e.op(OpCode::Not);
            e.ret();
        }),
        ["arg0", "Not"]
    );
    assert_eq!(
        simp(|e| {
            e.ldarg(0);
            e.op(OpCode::Neg);
            e.ret();
        }),
        ["arg0", "Neg"]
    );
}

/// Only `int32`-like leaves are lifted: a `long`, a float or an argument of
/// unknown type bounds the window instead.
#[test]
fn lifts_only_int32_leaves() {
    let body = Emitter::build(|e| {
        e.ldarg(0);
        e.ldarg(0);
        e.op(OpCode::Sub);
        e.ret();
    });
    for arg in [
        TypeSig::INT64,
        TypeSig::FLOAT64,
        TypeSig::Primitive(hao::dotnet::signature::PrimitiveType::I),
    ] {
        let mut blocks = Blocks::from_body(&body)
            .unwrap()
            .with_argument_types(vec![arg]);
        assert!(!simplify(&mut blocks));
    }
    let mut unknown = Blocks::from_body(&body).unwrap();
    assert!(!simplify(&mut unknown), "an untyped argument is not lifted");
    let mut int = Blocks::from_body(&body)
        .unwrap()
        .with_argument_types(vec![TypeSig::INT32]);
    assert!(simplify(&mut int));
}
