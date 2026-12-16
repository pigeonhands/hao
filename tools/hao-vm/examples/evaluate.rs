//! Evaluate IL two ways: abstract emulation of a straight-line run, and concrete
//! interpretation of a whole method (branches and loops included).
//!
//! The two bodies also show when each authoring style fits: the straight-line
//! stack expression is clearest hand-built with [`Emitter`]; the method with a
//! real loop reads best as [`managed_body!`](hao::managed_body) — the same macro
//! the VM uses to emit its own interpreter.
//!
//! Run with: `cargo run -p hao-vm --example evaluate`

use hao::dotnet::il::{Emitter, OpCode};
use hao::managed_body;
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
    let mut emu = Emulator::with_max_stack(1, 0, body.max_stack as usize);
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
    let loop_body = managed_body! {
        params(n: i32),
        result: i32,
        body {
            let sum: i32 = 0;
            let i: i32 = 0;
            while i < n {
                sum += i;
                i += 1;
            }
            return sum;
        },
    };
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
