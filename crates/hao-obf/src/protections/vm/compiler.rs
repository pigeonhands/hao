//! Compile a method body's CIL into VM [bytecode](super::isa).
//!
//! Translation is per-instruction and 1:1: each CIL instruction becomes one
//! [`VmInstr`], so a CIL branch — whose target hao stores as an *instruction
//! index* ([`Label`]) — maps to the bytecode offset of that same instruction.
//! Resolution is two passes: translate (targets held as indices), sum each
//! instruction's [`encoded_len`](VmInstr::encoded_len) to get every
//! instruction's offset (plus the one-past-end offset, the target of a branch
//! that falls off the end), then rewrite each branch index to its offset. The
//! encoded size never depends on a target's value, so the offsets computed in
//! pass two are exact before pass three fills them in.
//!
//! [`supported`] is the gate: a subset of `hao-vm`'s `is_interpretable` — no
//! exception handlers, and every opcode in the v1 integer core. A method that
//! uses anything else is left unvirtualized, so partial coverage stays correct.

use hao::dotnet::il::{Instruction, Label, MethodBody, OpCode, Operand};

use super::isa::VmInstr;

/// Why a method body could not be compiled to VM bytecode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompileError {
    /// The method has exception handlers, which the VM does not model.
    HasExceptionHandlers,
    /// An opcode the v1 VM does not model.
    Unsupported(OpCode),
    /// An opcode whose operand was not the expected shape (malformed IL).
    BadOperand(OpCode),
    /// A branch target index outside the instruction list (malformed IL).
    BadTarget(usize),
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompileError::HasExceptionHandlers => {
                f.write_str("method has exception handlers, which the VM does not model")
            }
            CompileError::Unsupported(op) => write!(f, "opcode {op:?} is not modeled by the VM"),
            CompileError::BadOperand(op) => write!(f, "opcode {op:?} has an unexpected operand"),
            CompileError::BadTarget(i) => write!(f, "branch target index {i} is out of range"),
        }
    }
}

impl std::error::Error for CompileError {}

/// Whether [`compile`] can handle `body`: no exception handlers and every
/// instruction in the modeled subset.
pub fn supported(body: &MethodBody) -> bool {
    body.exception_handlers.is_empty() && body.instructions.iter().all(|i| translate(i).is_ok())
}

/// Compiles `body`'s CIL into VM bytecode. The method's entry point is offset 0.
pub fn compile(body: &MethodBody) -> Result<Vec<u8>, CompileError> {
    if !body.exception_handlers.is_empty() {
        return Err(CompileError::HasExceptionHandlers);
    }

    // Pass 1: translate, with branch targets still as instruction indices.
    let mut vm: Vec<VmInstr> = Vec::with_capacity(body.instructions.len());
    for insn in &body.instructions {
        vm.push(translate(insn)?);
    }

    // Pass 2: the bytecode offset each instruction starts at, plus the
    // one-past-end offset (index == instructions.len(), a fall-off-the-end
    // branch target).
    let mut offsets: Vec<u32> = Vec::with_capacity(vm.len() + 1);
    let mut acc: u32 = 0;
    for i in &vm {
        offsets.push(acc);
        acc += i.encoded_len() as u32;
    }
    offsets.push(acc);

    // Pass 3: rewrite each branch's target index to its bytecode offset.
    for i in &mut vm {
        retarget(i, &offsets)?;
    }

    // Emit.
    let mut out = Vec::with_capacity(acc as usize);
    for i in &vm {
        i.encode(&mut out);
    }
    Ok(out)
}

/// Rewrites a branch instruction's target(s) from instruction index to bytecode
/// offset via `offsets`; leaves non-branches untouched.
fn retarget(instr: &mut VmInstr, offsets: &[u32]) -> Result<(), CompileError> {
    let map = |idx: &mut u32| -> Result<(), CompileError> {
        *idx = *offsets
            .get(*idx as usize)
            .ok_or(CompileError::BadTarget(*idx as usize))?;
        Ok(())
    };
    match instr {
        VmInstr::Br(t)
        | VmInstr::Brtrue(t)
        | VmInstr::Brfalse(t)
        | VmInstr::Beq(t)
        | VmInstr::BneUn(t)
        | VmInstr::Bge(t)
        | VmInstr::BgeUn(t)
        | VmInstr::Bgt(t)
        | VmInstr::BgtUn(t)
        | VmInstr::Ble(t)
        | VmInstr::BleUn(t)
        | VmInstr::Blt(t)
        | VmInstr::BltUn(t) => map(t)?,
        VmInstr::Switch(targets) => {
            for t in targets {
                map(t)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Translates one CIL instruction to a [`VmInstr`], branch targets kept as
/// instruction indices (resolved to offsets later).
fn translate(insn: &Instruction) -> Result<VmInstr, CompileError> {
    use OpCode as O;
    let op = insn.opcode;
    Ok(match op {
        // stack
        O::Nop => VmInstr::Nop,
        O::Pop => VmInstr::Pop,
        O::Dup => VmInstr::Dup,
        O::Ldnull => VmInstr::LdNull,

        // integer constants (compact forms carry the value in the opcode)
        O::Ldc_I4_M1 => VmInstr::LdcI4(-1),
        O::Ldc_I4_0 => VmInstr::LdcI4(0),
        O::Ldc_I4_1 => VmInstr::LdcI4(1),
        O::Ldc_I4_2 => VmInstr::LdcI4(2),
        O::Ldc_I4_3 => VmInstr::LdcI4(3),
        O::Ldc_I4_4 => VmInstr::LdcI4(4),
        O::Ldc_I4_5 => VmInstr::LdcI4(5),
        O::Ldc_I4_6 => VmInstr::LdcI4(6),
        O::Ldc_I4_7 => VmInstr::LdcI4(7),
        O::Ldc_I4_8 => VmInstr::LdcI4(8),
        O::Ldc_I4_S | O::Ldc_I4 => VmInstr::LdcI4(int32(insn)?),
        O::Ldc_I8 => VmInstr::LdcI8(int64(insn)?),

        // arguments
        O::Ldarg_0 => VmInstr::Ldarg(0),
        O::Ldarg_1 => VmInstr::Ldarg(1),
        O::Ldarg_2 => VmInstr::Ldarg(2),
        O::Ldarg_3 => VmInstr::Ldarg(3),
        O::Ldarg | O::Ldarg_S => VmInstr::Ldarg(arg(insn)?),
        O::Starg | O::Starg_S => VmInstr::Starg(arg(insn)?),

        // locals
        O::Ldloc_0 => VmInstr::Ldloc(0),
        O::Ldloc_1 => VmInstr::Ldloc(1),
        O::Ldloc_2 => VmInstr::Ldloc(2),
        O::Ldloc_3 => VmInstr::Ldloc(3),
        O::Ldloc | O::Ldloc_S => VmInstr::Ldloc(local(insn)?),
        O::Stloc_0 => VmInstr::Stloc(0),
        O::Stloc_1 => VmInstr::Stloc(1),
        O::Stloc_2 => VmInstr::Stloc(2),
        O::Stloc_3 => VmInstr::Stloc(3),
        O::Stloc | O::Stloc_S => VmInstr::Stloc(local(insn)?),

        // arithmetic / bitwise
        O::Add => VmInstr::Add,
        O::Sub => VmInstr::Sub,
        O::Mul => VmInstr::Mul,
        O::Div => VmInstr::Div,
        O::Div_Un => VmInstr::DivUn,
        O::Rem => VmInstr::Rem,
        O::Rem_Un => VmInstr::RemUn,
        O::And => VmInstr::And,
        O::Or => VmInstr::Or,
        O::Xor => VmInstr::Xor,
        O::Shl => VmInstr::Shl,
        O::Shr => VmInstr::Shr,
        O::Shr_Un => VmInstr::ShrUn,
        O::Neg => VmInstr::Neg,
        O::Not => VmInstr::Not,

        // comparisons
        O::Ceq => VmInstr::Ceq,
        O::Cgt => VmInstr::Cgt,
        O::Cgt_Un => VmInstr::CgtUn,
        O::Clt => VmInstr::Clt,
        O::Clt_Un => VmInstr::CltUn,

        // branches (target index resolved to offset later)
        O::Br | O::Br_S => VmInstr::Br(target(insn)?),
        O::Brtrue | O::Brtrue_S => VmInstr::Brtrue(target(insn)?),
        O::Brfalse | O::Brfalse_S => VmInstr::Brfalse(target(insn)?),
        O::Beq | O::Beq_S => VmInstr::Beq(target(insn)?),
        O::Bne_Un | O::Bne_Un_S => VmInstr::BneUn(target(insn)?),
        O::Bge | O::Bge_S => VmInstr::Bge(target(insn)?),
        O::Bge_Un | O::Bge_Un_S => VmInstr::BgeUn(target(insn)?),
        O::Bgt | O::Bgt_S => VmInstr::Bgt(target(insn)?),
        O::Bgt_Un | O::Bgt_Un_S => VmInstr::BgtUn(target(insn)?),
        O::Ble | O::Ble_S => VmInstr::Ble(target(insn)?),
        O::Ble_Un | O::Ble_Un_S => VmInstr::BleUn(target(insn)?),
        O::Blt | O::Blt_S => VmInstr::Blt(target(insn)?),
        O::Blt_Un | O::Blt_Un_S => VmInstr::BltUn(target(insn)?),
        O::Switch => VmInstr::Switch(switch_targets(insn)?),

        O::Ret => VmInstr::Ret,

        other => return Err(CompileError::Unsupported(other)),
    })
}

fn int32(insn: &Instruction) -> Result<i32, CompileError> {
    match insn.operand {
        Operand::Int32(v) => Ok(v),
        _ => Err(CompileError::BadOperand(insn.opcode)),
    }
}

fn int64(insn: &Instruction) -> Result<i64, CompileError> {
    match insn.operand {
        Operand::Int64(v) => Ok(v),
        _ => Err(CompileError::BadOperand(insn.opcode)),
    }
}

fn arg(insn: &Instruction) -> Result<u16, CompileError> {
    match insn.operand {
        Operand::Arg(n) => Ok(n),
        _ => Err(CompileError::BadOperand(insn.opcode)),
    }
}

fn local(insn: &Instruction) -> Result<u16, CompileError> {
    match insn.operand {
        Operand::Local(n) => Ok(n),
        _ => Err(CompileError::BadOperand(insn.opcode)),
    }
}

fn target(insn: &Instruction) -> Result<u32, CompileError> {
    match &insn.operand {
        Operand::Target(Label(i)) => Ok(*i as u32),
        _ => Err(CompileError::BadOperand(insn.opcode)),
    }
}

fn switch_targets(insn: &Instruction) -> Result<Vec<u32>, CompileError> {
    match &insn.operand {
        Operand::Switch(labels) => Ok(labels.iter().map(|Label(i)| *i as u32).collect()),
        _ => Err(CompileError::BadOperand(insn.opcode)),
    }
}

#[cfg(test)]
mod tests {
    use super::super::isa::decode_all;
    use super::*;
    use hao::dotnet::il::Emitter;

    fn decode(bc: &[u8]) -> Vec<VmInstr> {
        decode_all(bc)
            .unwrap()
            .into_iter()
            .map(|(_, i)| i)
            .collect()
    }

    #[test]
    fn compiles_add_to_normalized_bytecode() {
        // int Add(int a, int b) => a + b;
        let body = Emitter::build(|e| {
            e.ldarg(0);
            e.ldarg(1);
            e.op(OpCode::Add);
            e.ret();
        });
        let bc = compile(&body).unwrap();
        assert_eq!(
            decode(&bc),
            vec![
                VmInstr::Ldarg(0),
                VmInstr::Ldarg(1),
                VmInstr::Add,
                VmInstr::Ret,
            ]
        );
    }

    #[test]
    fn resolves_branch_targets_to_bytecode_offsets() {
        // if the branch is taken it skips the ldc.i4.0; the target is the
        // instruction *after* it. Layout (offsets):
        //   0: Ldarg(0)   @0  (3 bytes)
        //   1: Brtrue  ->(index 3)  @3  (5 bytes)
        //   2: LdcI4(0)   @8  (5 bytes)
        //   3: Ret        @13
        let body = Emitter::build(|e| {
            let done = e.label();
            e.ldarg(0);
            e.branch(OpCode::Brtrue, done);
            e.ldc_i4(0);
            e.mark(done);
            e.ret();
        });
        let bc = compile(&body).unwrap();
        let decoded = decode(&bc);
        // The Brtrue target is the Ret's offset.
        let ret_offset = decode_all(&bc)
            .unwrap()
            .into_iter()
            .find(|(_, i)| *i == VmInstr::Ret)
            .unwrap()
            .0;
        assert_eq!(decoded[1], VmInstr::Brtrue(ret_offset));
    }

    #[test]
    fn unsupported_opcode_is_rejected() {
        // ldsfld is not in the v1 subset.
        let body = Emitter::build(|e| {
            e.op(OpCode::Ldarg_0);
            e.ret();
        });
        assert!(supported(&body));

        let body2 = Emitter::build(|e| {
            e.op(OpCode::Conv_R8); // not yet modeled
            e.ret();
        });
        assert!(!supported(&body2));
        assert_eq!(
            compile(&body2),
            Err(CompileError::Unsupported(OpCode::Conv_R8))
        );
    }
}
