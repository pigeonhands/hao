//! What the value passes assume about locals must hold for every local. Each
//! test builds a console program with a local that breaks an assumption,
//! deobfuscates it, and checks it prints the same.

mod support;

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::*;
use support::program::{deobfuscate_and_compare, Program};

/// `Main` calls `check(argument)`, which prints its own result so that the
/// call isn't replaced by it.
fn call_with(program: Program, check: Entry<Method>, argument: i32) -> Module {
    program.finish(Emitter::build(move |e| {
        e.ldc_i4(argument).call(check.clone()).ret();
    }))
}

fn check_signature() -> MethodSig {
    MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32])
}

/// ```text
/// static void Check(int a) { sbyte t = (sbyte)(a + 200); print(t - a); }   // -56 for 0
/// ```
///
/// Storing into the `sbyte` local truncates; the expression stored isn't what
/// a later load reads.
fn truncating_local() -> Module {
    let program = Program::new("SmallLocal");
    let write_line = program.write_line.clone();
    let check = program.add_static(
        "Check",
        check_signature(),
        Emitter::build(|e| {
            let t = e.declare_local(TypeSig::SBYTE);
            e.ldarg(0).ldc_i4(200).op(OpCode::Add).stloc(t);
            e.ldloc(t).ldarg(0).op(OpCode::Sub);
            e.call(&write_line);
            e.ret();
        }),
    );
    call_with(program, check, 0)
}

#[test]
fn a_store_into_a_small_local_is_not_forwarded() {
    deobfuscate_and_compare("SmallLocal", truncating_local);
}

/// ```text
/// static void Check(int a) { int x = 0; ref int r = ref x;
///     if (a != 0) a = 1;
///     x = 1; r = 5;
///     print(x == 1 ? 10 : 20); }                          // 20
/// ```
///
/// `x` is assigned a constant, then written through a reference taken earlier.
fn local_written_through_a_reference() -> Module {
    let program = Program::new("RefLocal");
    let write_line = program.write_line.clone();
    let check = program.add_static(
        "Check",
        check_signature(),
        Emitter::build(|e| {
            let x = e.declare_local(TypeSig::INT32);
            let r = e.declare_local(TypeSig::ByRef(Box::new(TypeSig::INT32)));
            let (join, other) = (e.label(), e.label());
            e.ldc_i4(0).stloc(x);
            e.ldloca(x).stloc(r);
            e.ldarg(0).branch(OpCode::Brfalse, join);
            e.ldc_i4(1).starg(0);
            e.mark(join);
            e.ldc_i4(1).stloc(x);
            e.ldloc(r).ldc_i4(5).op(OpCode::Stind_I4);
            e.ldloc(x).ldc_i4(1).branch(OpCode::Bne_Un, other);
            e.ldc_i4(10).call(&write_line).ret();
            e.mark(other);
            e.ldc_i4(20).call(&write_line).ret();
        }),
    );
    call_with(program, check, 3)
}

#[test]
fn a_local_whose_address_is_taken_is_never_a_known_value() {
    deobfuscate_and_compare("RefLocal", local_written_through_a_reference);
}

/// ```text
/// static void Check(int a) { int t0 = a ^ 7, t1 = (t0 & a) ^ (t0 | 3), …;
///     print(t40); }
/// ```
///
/// Each temporary holds the previous one twice, so the expression they spell
/// out together doubles at every step.
fn doubling_temporaries() -> Module {
    let program = Program::new("Doubling");
    let write_line = program.write_line.clone();
    let check = program.add_static(
        "Check",
        check_signature(),
        Emitter::build(|e| {
            let mut previous = e.declare_local(TypeSig::INT32);
            e.ldarg(0).ldc_i4(7).op(OpCode::Xor).stloc(previous);
            for _ in 0..40 {
                let next = e.declare_local(TypeSig::INT32);
                e.ldloc(previous).ldarg(0).op(OpCode::And);
                e.ldloc(previous).ldc_i4(3).op(OpCode::Or);
                e.op(OpCode::Xor).stloc(next);
                previous = next;
            }
            e.ldloc(previous).call(&write_line);
            e.ret();
        }),
    );
    call_with(program, check, 12345)
}

#[test]
fn temporaries_that_double_the_expression_stay_temporaries() {
    deobfuscate_and_compare("Doubling", doubling_temporaries);
}
