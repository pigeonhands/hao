//! hao-obf's MBA substitution vs hao-deob, best-effort.
//!
//! hao-obf randomizes the MBA identity per site; hao-deob's symbolic normalizer
//! (`engine::simplify_expr`) folds algebraically rather than by a fixed shape,
//! but the obf is never shaped to make recovery succeed. What this asserts
//! instead is the pair of properties that must always hold:
//!
//! 1. hao-obf actually substituted the op (a bitwise op appears, body grew).
//! 2. hao-deob is *sound*: whatever it does — fully reverse, partially simplify,
//!    or leave the expansion in place — its output still computes `a + b`.
//!
//! Correctness of the obfuscation itself (that the expansion computes `a + b`)
//! is proven by evaluation in hao-obf's own unit tests, not here.

use hao::dotnet::il::{Const, Instruction, MethodBody, OpCode, Operand};
use hao::prelude::*;
use hao_obf::protections::mba::Mba;
use hao_obf::Obfuscator;

/// `static int Add(int a, int b) => a + b;`
fn module_with_add() -> Module {
    let mut module = Module::new("Mba", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Mba", "Holder").unwrap();
    holder.add_method(
        Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Add);
            e.ret();
        })),
    );
    module
}

fn add_body(module: &Module) -> MethodBody {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Add")
        .expect("Add exists")
        .get()
        .body
        .clone()
        .expect("Add has a body")
}

fn has_bitwise(body: &MethodBody) -> bool {
    body.instructions.iter().any(|i| {
        matches!(
            i.opcode,
            OpCode::And | OpCode::Or | OpCode::Xor | OpCode::Not
        )
    })
}

/// The argument index of a load-argument opcode, if it is one.
fn arg_index(instr: &Instruction) -> Option<usize> {
    use OpCode::*;
    Some(match instr.opcode {
        Ldarg_0 => 0,
        Ldarg_1 => 1,
        Ldarg_2 => 2,
        Ldarg_3 => 3,
        Ldarg | Ldarg_S => match instr.operand {
            Operand::Arg(i) => i as usize,
            _ => return None,
        },
        _ => return None,
    })
}

/// Evaluate an `Add(a, b)`-shaped body on a tiny stack machine (the only opcodes
/// an MBA expansion of integer loads can leave are arg/const loads, the integer
/// binops, `not`, and `ret`).
fn eval_body(body: &MethodBody, args: &[i32]) -> i32 {
    let mut stack: Vec<i32> = Vec::new();
    for insn in &body.instructions {
        use OpCode::*;
        match insn.opcode {
            Ret => break,
            Not => {
                let x = stack.pop().expect("not operand");
                stack.push(!x);
            }
            Add | Sub | Mul | And | Or | Xor => {
                let b = stack.pop().expect("rhs");
                let a = stack.pop().expect("lhs");
                stack.push(match insn.opcode {
                    Add => a.wrapping_add(b),
                    Sub => a.wrapping_sub(b),
                    Mul => a.wrapping_mul(b),
                    And => a & b,
                    Or => a | b,
                    Xor => a ^ b,
                    _ => unreachable!(),
                });
            }
            _ => {
                if let Some(Const::I4(v)) = insn.const_value() {
                    stack.push(v);
                } else if let Some(idx) = arg_index(insn) {
                    stack.push(args[idx]);
                } else {
                    panic!("unhandled opcode in MBA body: {:?}", insn.opcode);
                }
            }
        }
    }
    stack.pop().expect("a result")
}

const INPUTS: [(i32, i32); 6] = [
    (0, 0),
    (1, 2),
    (-5, 7),
    (i32::MIN, i32::MAX),
    (123_456, -987_654),
    (-1, -1),
];

#[test]
fn mba_substitution_is_sound_through_deob() {
    let mut module = module_with_add();
    Obfuscator::new()
        .with_seed(1)
        .add_protection(Mba::new())
        .obfuscate(&mut module)
        .unwrap();

    // 1. hao-obf substituted the op with some MBA expansion (shape-agnostic).
    let obf = add_body(&module);
    assert!(has_bitwise(&obf), "hao-obf should emit an MBA expansion");
    for (a, b) in INPUTS {
        assert_eq!(
            eval_body(&obf, &[a, b]),
            a.wrapping_add(b),
            "obf computes a+b"
        );
    }

    // 2. hao-deob is sound: best-effort reversal, but the result still computes
    //    a+b whether or not its fixed codebook matched the randomized form.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = add_body(&module);
    for (a, b) in INPUTS {
        assert_eq!(
            eval_body(&deob, &[a, b]),
            a.wrapping_add(b),
            "deob output must still compute a+b"
        );
    }
}
