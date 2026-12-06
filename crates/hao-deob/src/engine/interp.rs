//! A bounded concrete interpreter for side-effect-free methods.
//!
//! Where [`emul`](crate::engine::emul) abstractly interprets one straight-line
//! run (and bails at the first branch), this executes a whole method with
//! *concrete* arguments, following branches and loops with a program counter
//! until it hits `ret` — bounded by a step budget so it always terminates.
//!
//! It only runs methods that are provably side-effect-free ([`is_interpretable`]):
//! value computation, local/argument traffic, and control flow, with no calls,
//! field/array access or exception handling. That makes it safe to replace a
//! call to such a method with the value it returns, and it is exactly what the
//! numeric constant decoders obfuscators emit (pure integer math, often with a
//! loop) reduce to.

use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};

use crate::engine::emul::{Emulator, Value};

/// Instructions executed before giving up — guards loops and non-termination.
pub const DEFAULT_BUDGET: usize = 1 << 20;

/// Interprets `body` with concrete `args`, returning the value it returns, if
/// the method [is interpretable](is_interpretable), terminates within
/// [`DEFAULT_BUDGET`] steps, and returns a known value.
pub fn eval(body: &MethodBody, args: &[Value]) -> Option<Value> {
    eval_with_budget(body, args, DEFAULT_BUDGET)
}

/// [`eval`] with an explicit step budget.
pub fn eval_with_budget(body: &MethodBody, args: &[Value], budget: usize) -> Option<Value> {
    if !is_interpretable(body) {
        return None;
    }
    let code = &body.instructions;
    let mut emu = Emulator::new(args.len(), body.locals.len());
    for (i, a) in args.iter().enumerate() {
        emu.set_arg(i, a.clone());
    }

    let mut pc = 0usize;
    let mut steps = 0usize;
    while pc < code.len() {
        steps += 1;
        if steps > budget {
            return None;
        }
        let insn = &code[pc];
        pc = match insn.opcode {
            OpCode::Ret => {
                let v = emu.peek();
                return v.is_known().then_some(v);
            }
            OpCode::Br | OpCode::Br_S => target(insn)?,
            OpCode::Brtrue | OpCode::Brtrue_S => {
                if emu.pop().as_bool()? {
                    target(insn)?
                } else {
                    pc + 1
                }
            }
            OpCode::Brfalse | OpCode::Brfalse_S => {
                if emu.pop().as_bool()? {
                    pc + 1
                } else {
                    target(insn)?
                }
            }
            OpCode::Beq | OpCode::Beq_S => branch_if(&mut emu, insn, pc, Cmp::Eq, false)?,
            OpCode::Bne_Un | OpCode::Bne_Un_S => branch_if(&mut emu, insn, pc, Cmp::Ne, true)?,
            OpCode::Bge | OpCode::Bge_S => branch_if(&mut emu, insn, pc, Cmp::Ge, false)?,
            OpCode::Bge_Un | OpCode::Bge_Un_S => branch_if(&mut emu, insn, pc, Cmp::Ge, true)?,
            OpCode::Bgt | OpCode::Bgt_S => branch_if(&mut emu, insn, pc, Cmp::Gt, false)?,
            OpCode::Bgt_Un | OpCode::Bgt_Un_S => branch_if(&mut emu, insn, pc, Cmp::Gt, true)?,
            OpCode::Ble | OpCode::Ble_S => branch_if(&mut emu, insn, pc, Cmp::Le, false)?,
            OpCode::Ble_Un | OpCode::Ble_Un_S => branch_if(&mut emu, insn, pc, Cmp::Le, true)?,
            OpCode::Blt | OpCode::Blt_S => branch_if(&mut emu, insn, pc, Cmp::Lt, false)?,
            OpCode::Blt_Un | OpCode::Blt_Un_S => branch_if(&mut emu, insn, pc, Cmp::Lt, true)?,
            OpCode::Switch => {
                let index = emu.pop().as_i32()?;
                let labels = match &insn.operand {
                    Operand::Switch(labels) => labels,
                    _ => return None,
                };
                usize::try_from(index)
                    .ok()
                    .and_then(|i| labels.get(i))
                    .map(|l| l.0)
                    .unwrap_or(pc + 1)
            }
            _ => {
                emu.emulate(insn);
                pc + 1
            }
        };
    }
    None
}

#[derive(Clone, Copy)]
enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Evaluates a two-operand comparison branch and returns the next pc.
fn branch_if(
    emu: &mut Emulator,
    insn: &Instruction,
    pc: usize,
    cmp: Cmp,
    unsigned: bool,
) -> Option<usize> {
    let b = emu.pop();
    let a = emu.pop();
    Some(if compare(&a, &b, cmp, unsigned)? {
        target(insn)?
    } else {
        pc + 1
    })
}

fn compare(a: &Value, b: &Value, cmp: Cmp, unsigned: bool) -> Option<bool> {
    match (a, b) {
        (Value::I32(x), Value::I32(y)) => Some(cmp_int(*x as i64, *y as i64, cmp, unsigned, 32)),
        (Value::I64(x), Value::I64(y)) => Some(cmp_int(*x, *y, cmp, unsigned, 64)),
        (Value::I32(x), Value::I64(y)) => Some(cmp_int(*x as i64, *y, cmp, unsigned, 64)),
        (Value::I64(x), Value::I32(y)) => Some(cmp_int(*x, *y as i64, cmp, unsigned, 64)),
        (Value::F64(x), Value::F64(y)) => Some(match cmp {
            Cmp::Eq => x == y,
            Cmp::Ne => x != y,
            Cmp::Lt => x < y,
            Cmp::Le => x <= y,
            Cmp::Gt => x > y,
            Cmp::Ge => x >= y,
        }),
        _ => None,
    }
}

fn cmp_int(a: i64, b: i64, cmp: Cmp, unsigned: bool, bits: u32) -> bool {
    if unsigned {
        let (ua, ub) = if bits == 32 {
            (a as u32 as u64, b as u32 as u64)
        } else {
            (a as u64, b as u64)
        };
        match cmp {
            Cmp::Eq => ua == ub,
            Cmp::Ne => ua != ub,
            Cmp::Lt => ua < ub,
            Cmp::Le => ua <= ub,
            Cmp::Gt => ua > ub,
            Cmp::Ge => ua >= ub,
        }
    } else {
        match cmp {
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
            Cmp::Lt => a < b,
            Cmp::Le => a <= b,
            Cmp::Gt => a > b,
            Cmp::Ge => a >= b,
        }
    }
}

/// The absolute instruction index a single-target branch jumps to.
fn target(insn: &Instruction) -> Option<usize> {
    match &insn.operand {
        Operand::Target(label) => Some(label.0),
        _ => None,
    }
}

/// Whether `body` contains only opcodes this interpreter can execute with no
/// observable side effects: value computation, local arrays, control flow, and
/// `ret`.
pub fn is_interpretable(body: &MethodBody) -> bool {
    body.exception_handlers.is_empty()
        && body.instructions.iter().all(|i| {
            is_value_opcode(i.opcode)
                || is_array_opcode(i.opcode)
                || is_branch_opcode(i.opcode)
                || i.opcode == OpCode::Ret
        })
}

/// Array opcodes the emulator models concretely. `ldelema` is excluded: it hands
/// out a managed pointer the interpreter can't track, so writes through it would
/// be missed.
fn is_array_opcode(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Newarr
            | Ldlen
            | Ldelem_I1
            | Ldelem_U1
            | Ldelem_I2
            | Ldelem_U2
            | Ldelem_I4
            | Ldelem_U4
            | Ldelem_I8
            | Ldelem_I
            | Ldelem_R4
            | Ldelem_R8
            | Ldelem_Ref
            | Ldelem
            | Stelem_I1
            | Stelem_I2
            | Stelem_I4
            | Stelem_I8
            | Stelem_I
            | Stelem_R4
            | Stelem_R8
            | Stelem_Ref
            | Stelem
    )
}

/// Whether `op` pushes/combines values with no side effect or control flow.
pub fn is_value_opcode(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Nop | Dup
            | Pop
            | Ldnull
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

fn is_branch_opcode(op: OpCode) -> bool {
    use OpCode::*;
    matches!(
        op,
        Br | Br_S
            | Brtrue
            | Brtrue_S
            | Brfalse
            | Brfalse_S
            | Beq
            | Beq_S
            | Bne_Un
            | Bne_Un_S
            | Bge
            | Bge_S
            | Bge_Un
            | Bge_Un_S
            | Bgt
            | Bgt_S
            | Bgt_Un
            | Bgt_Un_S
            | Ble
            | Ble_S
            | Ble_Un
            | Ble_Un_S
            | Blt
            | Blt_S
            | Blt_Un
            | Blt_Un_S
            | Switch
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::dotnet::signature::TypeSig;

    #[test]
    fn evaluates_straight_line() {
        // return 6 * 7;
        let body = Emitter::build(|e| {
            e.ldc_i4(6);
            e.ldc_i4(7);
            e.op(OpCode::Mul);
            e.ret();
        });
        assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
    }

    #[test]
    fn evaluates_loop() {
        // int sum = 0; for (int i = 0; i < n; i++) sum += i; return sum;  (n = arg0)
        let body = Emitter::build(|e| {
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
        // sum of 0..5 = 10
        assert_eq!(eval(&body, &[Value::I32(5)]), Some(Value::I32(10)));
    }

    #[test]
    fn rejects_unknown_argument() {
        let body = Emitter::build(|e| {
            e.ldarg(0);
            e.ldc_i4(1);
            e.op(OpCode::Add);
            e.ret();
        });
        assert_eq!(eval(&body, &[Value::Unknown]), None);
    }

    #[test]
    fn budget_stops_infinite_loop() {
        // for (;;) {}  — never returns
        let body = Emitter::build(|e| {
            let head = e.label();
            e.mark(head);
            e.branch(OpCode::Br, head);
        });
        assert_eq!(eval_with_budget(&body, &[], 10_000), None);
    }

    #[test]
    fn evaluates_array() {
        use hao::dotnet::il::{Instruction, MethodBody};
        use OpCode::*;
        // int[] a = new int[2]; a[0] = 40; a[1] = 2; return a[0] + a[1];  == 42
        // Built by hand because hao has no `newarr` emitter helper; the type-token
        // operand is irrelevant to evaluation, so `simple` (no operand) suffices.
        let body = MethodBody {
            instructions: vec![
                Instruction::ldc_i4(2),
                Instruction::simple(Newarr),
                Instruction::simple(Stloc_0),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(0),
                Instruction::ldc_i4(40),
                Instruction::simple(Stelem_I4),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(1),
                Instruction::ldc_i4(2),
                Instruction::simple(Stelem_I4),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(0),
                Instruction::simple(Ldelem_I4),
                Instruction::simple(Ldloc_0),
                Instruction::ldc_i4(1),
                Instruction::simple(Ldelem_I4),
                Instruction::simple(Add),
                Instruction::simple(Ret),
            ],
            locals: vec![TypeSig::INT32],
            ..Default::default()
        };
        assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
    }
}
