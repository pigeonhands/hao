//! `il_emit!` builds the same IL as the hand-written `Emitter` calls, composes
//! several fragments into one emitter, and honours `crate = <path>`. (Execution
//! under `dotnet` is covered by `il_emit_run.rs`.)

use hao::dotnet::il::{Emitter, OpCode};

fn opcodes(build: impl FnOnce(&mut Emitter)) -> Vec<OpCode> {
    Emitter::build(build)
        .instructions
        .iter()
        .map(|i| i.opcode)
        .collect()
}

/// `amount = amount / 2;` over a patched argument: the macro emits the same
/// `ldarg / ldc.i4 / div / starg` the hand-written form does.
#[test]
fn matches_hand_written_argument_arithmetic() {
    let by_macro = opcodes(|e| {
        hao::il_emit! {
            emitter: e,
            params(amount: i32),
            body { amount = amount / 2; },
        }
    });
    let by_hand = opcodes(|e| {
        e.ldarg(0).ldc_i4(2).op(OpCode::Div).starg(0);
    });
    assert_eq!(by_macro, by_hand);
}

/// Two fragments emitted into one emitter land back to back, in order.
#[test]
fn two_fragments_compose_in_one_emitter() {
    let combined = opcodes(|e| {
        hao::il_emit! { emitter: e, params(a: i32), body { a = a + a; }, }
        hao::il_emit! { emitter: e, params(a: i32), body { a = a - a; }, }
        e.ret();
    });
    // ldarg.0,ldarg.0,add,starg.s  then the subtract form  then ret.
    assert_eq!(
        combined,
        vec![
            OpCode::Ldarg_0,
            OpCode::Ldarg_0,
            OpCode::Add,
            OpCode::Starg_S,
            OpCode::Ldarg_0,
            OpCode::Ldarg_0,
            OpCode::Sub,
            OpCode::Starg_S,
            OpCode::Ret,
        ]
    );
}

/// A fragment that declares a local gets a slot after the emitter's existing
/// ones, so composing with `declare_local` is sound.
#[test]
fn a_fragment_local_follows_existing_locals() {
    let body = Emitter::build(|e| {
        let outer = e.declare_local(hao::dotnet::signature::TypeSig::INT32);
        assert_eq!(outer, 0);
        hao::il_emit! {
            emitter: e,
            params(a: i32),
            body { let doubled: i32 = a + a; a = doubled; },
        }
        e.ret();
    });
    // The macro's `doubled` is the second local.
    assert_eq!(body.locals.len(), 2);
}

/// `crate = <path>,` leads the invocation (for crates that reach `hao` by
/// another path); here `::hao` is just the ordinary path.
#[test]
fn honours_an_explicit_crate_path() {
    let ops = opcodes(|e| {
        hao::il_emit! {
            crate = ::hao,
            emitter: e,
            params(a: i32),
            body { a = a + a; },
        }
    });
    assert_eq!(
        ops,
        vec![
            OpCode::Ldarg_0,
            OpCode::Ldarg_0,
            OpCode::Add,
            OpCode::Starg_S
        ]
    );
}
