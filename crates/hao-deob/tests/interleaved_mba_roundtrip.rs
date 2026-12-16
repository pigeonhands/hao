//! hao-obf's *interleaved* MBA substitution vs hao-deob.
//!
//! [`InterleavedMba`] MBA-expands several arithmetic sites in a block and spills
//! every subterm into a fresh temporary, interleaving the steps so no single
//! expression reads as a contiguous run of IL (see hao-obf's module docs). That
//! `stloc`/`ldloc` spill is exactly what bounds the normalizer's liftable windows,
//! so plain symbolic folding can't re-coalesce it.
//!
//! hao-deob's answer is *symbolic single-definition forwarding*
//! (`engine::simplify_expr`): a single-def, non-aliased temp fed by a liftable
//! window is bound to that window's value and substituted at later reads, so the
//! expression re-coalesces and folds. As with [`mba_roundtrip`], the obf is never
//! shaped to make recovery succeed — the invariant proven here is:
//!
//! 1. hao-obf actually interleaved (bitwise ops *and* spill temporaries appear).
//! 2. hao-deob is **sound**: its output still computes the original function.
//! 3. hao-deob makes real progress: the MBA and its spill temps are gone.
//!
//! Correctness of the obfuscation itself is proven by execution in hao-obf's own
//! tests, not here.

use hao::dotnet::il::{Const, Instruction, MethodBody, OpCode, Operand};
use hao::prelude::*;
use hao_obf::protections::interleaved_mba::InterleavedMba;
use hao_obf::protections::mba::Mba;
use hao_obf::Obfuscator;

/// `static int Compute(int a, int b, int c, int d) => (a + b) * (c - d);`
///
/// Two independent leaf sites (`a + b`, `c - d`) in one block, so interleaving has
/// something to interleave.
fn module_with_compute() -> Module {
    let mut module = Module::new("IMba", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("IMba", "Holder").unwrap();
    holder.add_method(
        Method::public_static(
            "Compute",
            MethodSig::new_static(
                TypeSig::INT32,
                vec![
                    TypeSig::INT32,
                    TypeSig::INT32,
                    TypeSig::INT32,
                    TypeSig::INT32,
                ],
            ),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Add);
            e.ldarg(2);
            e.ldarg(3);
            e.op(OpCode::Sub);
            e.op(OpCode::Mul);
            e.ret();
        })),
    );
    module
}

fn compute_body(module: &Module) -> MethodBody {
    module
        .all_methods()
        .into_iter()
        .find(|m| m.get().name == "Compute")
        .expect("Compute exists")
        .get()
        .body
        .clone()
        .expect("Compute has a body")
}

fn has_bitwise(body: &MethodBody) -> bool {
    body.instructions.iter().any(|i| {
        matches!(
            i.opcode,
            OpCode::And | OpCode::Or | OpCode::Xor | OpCode::Not
        )
    })
}

fn has_locals(body: &MethodBody) -> bool {
    body.instructions.iter().any(|i| {
        matches!(
            i.opcode,
            OpCode::Stloc
                | OpCode::Stloc_S
                | OpCode::Stloc_0
                | OpCode::Stloc_1
                | OpCode::Stloc_2
                | OpCode::Stloc_3
                | OpCode::Ldloc
                | OpCode::Ldloc_S
                | OpCode::Ldloc_0
                | OpCode::Ldloc_1
                | OpCode::Ldloc_2
                | OpCode::Ldloc_3
        )
    })
}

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

/// `(kind, slot)` of a local access — `true` = store, `false` = load.
fn local_ref(instr: &Instruction) -> Option<(bool, u16)> {
    use OpCode::*;
    let slot = || match instr.operand {
        Operand::Local(i) => Some(i),
        _ => None,
    };
    Some(match instr.opcode {
        Ldloc_0 => (false, 0),
        Ldloc_1 => (false, 1),
        Ldloc_2 => (false, 2),
        Ldloc_3 => (false, 3),
        Ldloc | Ldloc_S => (false, slot()?),
        Stloc_0 => (true, 0),
        Stloc_1 => (true, 1),
        Stloc_2 => (true, 2),
        Stloc_3 => (true, 3),
        Stloc | Stloc_S => (true, slot()?),
        _ => return None,
    })
}

/// Evaluates an interleaved-MBA body on a tiny stack machine with locals (the
/// obfuscation leaves only arg/const/local loads, the integer binops, `not`/`neg`,
/// and local stores).
fn eval_body(body: &MethodBody, args: &[i32]) -> i32 {
    use std::collections::HashMap;
    let mut stack: Vec<i32> = Vec::new();
    let mut locals: HashMap<u16, i32> = HashMap::new();
    for insn in &body.instructions {
        use OpCode::*;
        match insn.opcode {
            Ret => break,
            Pop => {
                stack.pop().expect("pop operand");
            }
            Dup => {
                let x = *stack.last().expect("dup operand");
                stack.push(x);
            }
            Not => {
                let x = stack.pop().expect("not operand");
                stack.push(!x);
            }
            Neg => {
                let x = stack.pop().expect("neg operand");
                stack.push(x.wrapping_neg());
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
                if let Some((is_store, slot)) = local_ref(insn) {
                    if is_store {
                        let v = stack.pop().expect("store operand");
                        locals.insert(slot, v);
                    } else {
                        stack.push(locals.get(&slot).copied().unwrap_or(0));
                    }
                } else if let Some(Const::I4(v)) = insn.const_value() {
                    stack.push(v);
                } else if let Some(idx) = arg_index(insn) {
                    stack.push(args[idx]);
                } else {
                    panic!(
                        "unhandled opcode in interleaved-MBA body: {:?}",
                        insn.opcode
                    );
                }
            }
        }
    }
    stack.pop().expect("a result")
}

const INPUTS: [(i32, i32, i32, i32); 6] = [
    (0, 0, 0, 0),
    (1, 2, 3, 4),
    (-5, 7, 11, -13),
    (i32::MIN, i32::MAX, i32::MAX, i32::MIN),
    (123_456, -987_654, 555, -111),
    (-1, -1, -1, -1),
];

fn expected(a: i32, b: i32, c: i32, d: i32) -> i32 {
    a.wrapping_add(b).wrapping_mul(c.wrapping_sub(d))
}

#[test]
fn interleaved_mba_is_reversed_and_sound() {
    let mut module = module_with_compute();
    // `mba` then `interleaved-mba` is hao-obf's default ordering; run both so the
    // adversary is the real stacked pipeline, not a lone pass.
    Obfuscator::new()
        .with_seed(7)
        .add_protection(Mba::new())
        .add_protection(InterleavedMba::new())
        .obfuscate(&mut module)
        .unwrap();

    // 1. hao-obf interleaved: bitwise MBA ops *and* spill temporaries appear.
    let obf = compute_body(&module);
    assert!(has_bitwise(&obf), "hao-obf should emit an MBA expansion");
    assert!(
        has_locals(&obf),
        "interleaved MBA should spill subterms into temporaries"
    );
    for (a, b, c, d) in INPUTS {
        assert_eq!(
            eval_body(&obf, &[a, b, c, d]),
            expected(a, b, c, d),
            "obf computes the function"
        );
    }

    // 2 & 3. hao-deob is sound and makes real progress: the result still computes
    // the original function, and the MBA + its spill temps are gone.
    let module = hao_deob::deobfuscate(module).unwrap();
    let deob = compute_body(&module);
    for (a, b, c, d) in INPUTS {
        assert_eq!(
            eval_body(&deob, &[a, b, c, d]),
            expected(a, b, c, d),
            "deob output must still compute the function"
        );
    }
    assert!(
        !has_bitwise(&deob),
        "the MBA expansion should be folded away: {:?}",
        deob.instructions
    );
    assert!(
        !has_locals(&deob),
        "the interleaving spill temporaries should be gone: {:?}",
        deob.instructions
    );
}
