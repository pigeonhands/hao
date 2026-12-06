//! Evaluate IL two ways: abstract emulation of a straight-line run, and concrete
//! interpretation of a whole method (branches and loops included).
//!
//! Run with: `cargo run -p hao-vm --example evaluate`

use hao::dotnet::il::{Emitter, OpCode};
use hao::dotnet::signature::TypeSig;
use hao_vm::{eval, Emulator, Value};

fn main() {
    // --- Abstract emulation: fold `arg0 * 10 + 5` with arg0 = 4 ---------------
    let body = Emitter::build(|e| {
        e.ldarg(0);
        e.ldc_i4(10);
        e.op(OpCode::Mul);
        e.ldc_i4(5);
        e.op(OpCode::Add);
        e.ret();
    });
    let mut emu = Emulator::new(1, 0);
    emu.set_arg(0, Value::I32(4));
    for insn in &body.instructions {
        if insn.opcode == OpCode::Ret {
            break;
        }
        emu.emulate(insn);
    }
    println!("abstract:  arg0*10+5 with arg0=4  => {:?}", emu.peek());

    // --- Concrete interpretation: a method with a real loop -------------------
    // int sum = 0; for (int i = 0; i < n; i++) sum += i; return sum;   (n = arg0)
    let loop_body = Emitter::build(|e| {
        let sum = e.declare_local(TypeSig::INT32);
        let i = e.declare_local(TypeSig::INT32);
        let head = e.label();
        let body_l = e.label();
        e.ldc_i4(0);
        e.stloc(sum);
        e.ldc_i4(0);
        e.stloc(i);
        e.branch(OpCode::Br, head);
        e.mark(body_l);
        e.ldloc(sum);
        e.ldloc(i);
        e.op(OpCode::Add);
        e.stloc(sum);
        e.ldloc(i);
        e.ldc_i4(1);
        e.op(OpCode::Add);
        e.stloc(i);
        e.mark(head);
        e.ldloc(i);
        e.ldarg(0);
        e.branch(OpCode::Blt, body_l);
        e.ldloc(sum);
        e.ret();
    });
    for n in [5, 10] {
        let r = eval(&loop_body, &[Value::I32(n)]);
        println!("concrete:  sum(0..{n})                => {r:?}");
    }

    // An unknown argument poisons the result — the interpreter declines.
    println!(
        "concrete:  sum(0..?) with unknown n   => {:?}",
        eval(&loop_body, &[Value::Unknown])
    );
}
