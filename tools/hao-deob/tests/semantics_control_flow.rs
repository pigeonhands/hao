//! Control-flow rewrites must follow the paths the program really takes. Each
//! test builds a console program whose flow tempts a rewrite into a shortcut,
//! deobfuscates it, and checks it prints the same.

mod support;

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::*;
use support::program::{deobfuscate_and_compare, print_each, Program};

/// ```text
/// static int Leaves() { int state;
///     try { state = 1; } finally { state = 2; }
///     switch (state) { case 0: return 10; case 1: return 20; case 2: return 30; }
///     return -1; }                                       // 30
/// ```
///
/// The `try` block reaches the dispatcher by a `leave`, and the `finally`
/// that runs on the way assigns the state.
fn dispatcher_entered_through_a_finally() -> Module {
    let program = Program::new("LeaveDispatch");
    let leaves = program.add_static(
        "Leaves",
        MethodSig::new_static(TypeSig::INT32, vec![]),
        Emitter::build(|e| {
            let state = e.declare_local(TypeSig::INT32);
            let (try_start, handler_start, dispatch) = (e.label(), e.label(), e.label());
            let cases = [e.label(), e.label(), e.label()];
            e.mark(try_start);
            e.ldc_i4(1).stloc(state);
            e.branch(OpCode::Leave, dispatch);
            e.mark(handler_start);
            e.ldc_i4(2).stloc(state);
            e.op(OpCode::Endfinally);
            e.mark(dispatch);
            e.exception_handler(None, try_start, handler_start, handler_start, dispatch);
            e.ldloc(state);
            e.switch(cases.to_vec());
            e.ldc_i4(-1).ret();
            for (case, result) in cases.into_iter().zip([10, 20, 30]) {
                e.mark(case);
                e.ldc_i4(result).ret();
            }
        }),
    );
    print_each(program, &[leaves])
}

#[test]
fn a_dispatcher_reached_by_leave_sees_what_the_finally_assigned() {
    deobfuscate_and_compare("LeaveDispatch", dispatcher_entered_through_a_finally);
}
