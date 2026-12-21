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

use hao::dotnet::il::{Instruction, Label, MemberToken, MethodBody, OpCode, Operand, SlotAccess};
use hao::dotnet::signature::{MemberRefSig, MethodSig, PrimitiveType, TypeSig};
use hao::prelude::MethodFlags;

use super::isa::{call_flags, OperandCipher, TagPermutation, VmInstr};

/// The method, field and string references a blob's instructions index into,
/// shared across every method compiled into one blob. The interpreter builds
/// `MethodBase`/`FieldInfo` arrays from these (and a `string[]`), and a
/// `Call`/`Ldfld`/`Ldstr` names an entry by position.
#[derive(Debug, Clone, Default)]
pub struct Tables {
    /// Call/newobj targets, as the operand token (its declaring type comes
    /// from [`MemberToken::declaring_type`] at emit time).
    pub methods: Vec<MemberToken>,
    /// `ldfld` field tokens.
    pub fields: Vec<MemberToken>,
    /// `ldstr` literals.
    pub strings: Vec<String>,
}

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
    /// A call/newobj the VM cannot model: an unresolved signature, a
    /// by-ref/pointer/vararg parameter, or too many arguments.
    UnsupportedCall(OpCode),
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
            CompileError::UnsupportedCall(op) => {
                write!(f, "{op:?} target is not modeled by the VM")
            }
        }
    }
}

impl std::error::Error for CompileError {}

/// Whether [`compile`] can handle `body`: no exception handlers and every
/// instruction in the modeled subset.
pub fn supported(body: &MethodBody) -> bool {
    let mut scratch = Tables::default();
    body.exception_handlers.is_empty()
        && body
            .instructions
            .iter()
            .all(|i| translate(i, &mut scratch).is_ok())
}

/// Compiles `body`'s CIL into VM bytecode. `base` is the offset the method's
/// bytecode will sit at in the shared blob, so branch targets come out as
/// absolute blob offsets (the method's entry point is `base`); pass 0 for a
/// standalone method.
pub fn compile(body: &MethodBody, base: u32, tables: &mut Tables) -> Result<Vec<u8>, CompileError> {
    compile_with(
        body,
        base,
        tables,
        &TagPermutation::identity(),
        &OperandCipher::identity(),
    )
}

/// Like [`compile`], but writes each instruction's tag byte through `perm` (the
/// per-build opcode-tag permutation) and enciphers its operand values with
/// `cipher` (the per-build operand keys). Neither affects branch-offset
/// arithmetic: the tag permutation changes only each leading tag byte, and the
/// cipher only operand *values*, never any instruction's encoded length.
pub fn compile_with(
    body: &MethodBody,
    base: u32,
    tables: &mut Tables,
    perm: &TagPermutation,
    cipher: &OperandCipher,
) -> Result<Vec<u8>, CompileError> {
    if !body.exception_handlers.is_empty() {
        return Err(CompileError::HasExceptionHandlers);
    }

    // Pass 1: translate, with branch targets still as instruction indices.
    let mut vm: Vec<VmInstr> = Vec::with_capacity(body.instructions.len());
    for insn in &body.instructions {
        vm.push(translate(insn, tables)?);
    }

    // Prologue: zero-initialize each non-reference local that may be *read before
    // it is assigned* to its typed default (boxed `0`/`0L`/`0f`/`0d`). Such a slot
    // must read as a typed zero, not the `object[]`'s null (which the value
    // handlers cannot unbox). A local that is always assigned before use needs no
    // init (the store establishes its value), and a reference local's null default
    // is already correct. Prepending shifts every real instruction, so branch and
    // switch target indices shift to match.
    let needs_init = locals_read_before_write(body);
    let prologue = typed_zero_prologue(&body.locals, &needs_init);
    if !prologue.is_empty() {
        let shift = prologue.len() as u32;
        for instr in &mut vm {
            shift_targets(instr, shift);
        }
        let mut combined = prologue;
        combined.append(&mut vm);
        vm = combined;
    }

    // Pass 2: the absolute blob offset each instruction starts at, plus the
    // one-past-end offset (index == instructions.len(), a fall-off-the-end
    // branch target).
    let mut offsets: Vec<u32> = Vec::with_capacity(vm.len() + 1);
    let mut acc: u32 = base;
    for i in &vm {
        offsets.push(acc);
        acc += i.encoded_len() as u32;
    }
    offsets.push(acc);

    // Pass 3: rewrite each branch's target index to its bytecode offset.
    for i in &mut vm {
        retarget(i, &offsets)?;
    }

    // Emit, remapping each tag byte through the permutation and enciphering
    // each operand with the per-build cipher.
    let mut out = Vec::with_capacity(acc as usize);
    for i in &vm {
        i.encode_with(&mut out, perm, cipher);
    }
    Ok(out)
}

/// Instructions that zero-initialize to its typed default (boxed
/// `0`/`0L`/`0f`/`0d`) each non-reference local for which `needs_init[i]` is set.
/// Reference locals keep the `object[]`'s null default, which is already their
/// correct zero.
fn typed_zero_prologue(locals: &[TypeSig], needs_init: &[bool]) -> Vec<VmInstr> {
    use PrimitiveType as P;
    let mut out = Vec::new();
    for (i, ty) in locals.iter().enumerate() {
        if !needs_init.get(i).copied().unwrap_or(false) {
            continue;
        }
        let init = match ty.unmodified() {
            TypeSig::Primitive(
                P::Boolean | P::Char | P::I1 | P::U1 | P::I2 | P::U2 | P::I4 | P::U4,
            ) => VmInstr::LdcI4(0),
            TypeSig::Primitive(P::I8 | P::U8) => VmInstr::LdcI8(0),
            TypeSig::Primitive(P::R4) => VmInstr::LdcR4(0),
            TypeSig::Primitive(P::R8) => VmInstr::LdcR8(0),
            _ => continue,
        };
        out.push(init);
        out.push(VmInstr::Stloc(i as u16));
    }
    out
}

/// For each local, whether it may be *read before it is assigned* on some path
/// from the method entry — a forward definite-assignment analysis over the CIL.
///
/// A local is flagged when a load of it is reachable without an assignment that
/// dominates every path to that load (the meet is intersection, so a local
/// counts as assigned at a point only if it is assigned on *all* paths reaching
/// it). `ldloca` (taking a local's address) counts as a read, conservatively, and
/// is not treated as an assignment. Sound: it never misses a genuine
/// read-before-write, so the VM never leaves such a slot as the unboxable null.
fn locals_read_before_write(body: &MethodBody) -> Vec<bool> {
    let instrs = &body.instructions;
    let num_locals = body.locals.len();
    let mut needs = vec![false; num_locals];
    if instrs.is_empty() || num_locals == 0 {
        return needs;
    }

    // `assigned_in[i]` is the set of locals assigned on *every* path reaching
    // instruction `i`; `None` until `i` is first reached.
    let mut assigned_in: Vec<Option<Vec<bool>>> = vec![None; instrs.len()];
    assigned_in[0] = Some(vec![false; num_locals]);
    let mut work = std::collections::VecDeque::from([0usize]);

    while let Some(i) = work.pop_front() {
        let a_in = match &assigned_in[i] {
            Some(a) => a.clone(),
            None => continue,
        };
        let insn = &instrs[i];
        if let Some(l) = local_loaded(insn) {
            let l = l as usize;
            if l < num_locals && !a_in[l] {
                needs[l] = true;
            }
        }
        let mut a_out = a_in;
        if let Some(l) = local_stored(insn) {
            let l = l as usize;
            if l < num_locals {
                a_out[l] = true;
            }
        }
        for succ in instruction_successors(instrs, i) {
            if succ >= instrs.len() {
                continue;
            }
            let merged = match &assigned_in[succ] {
                None => a_out.clone(),
                Some(existing) => existing
                    .iter()
                    .zip(&a_out)
                    .map(|(x, y)| *x && *y)
                    .collect::<Vec<_>>(),
            };
            if assigned_in[succ].as_ref() != Some(&merged) {
                assigned_in[succ] = Some(merged);
                work.push_back(succ);
            }
        }
    }
    needs
}

/// The instruction indices control may reach directly after instruction `i`
/// (fall-through and/or branch targets), by its opcode's flow control.
fn instruction_successors(instrs: &[Instruction], i: usize) -> Vec<usize> {
    use hao::dotnet::il::FlowControl;
    let insn = &instrs[i];
    let targets = || match &insn.operand {
        Operand::Target(label) => vec![label.0],
        Operand::Switch(labels) => labels.iter().map(|l| l.0).collect(),
        _ => Vec::new(),
    };
    match insn.opcode.flow_control() {
        FlowControl::Return | FlowControl::Throw => Vec::new(),
        FlowControl::Branch => targets(),
        FlowControl::CondBranch => {
            let mut succ = targets();
            succ.push(i + 1);
            succ
        }
        FlowControl::Next | FlowControl::Call | FlowControl::Break | FlowControl::Meta => {
            vec![i + 1]
        }
    }
}

/// The local slot a `ldloc`/`ldloc.N`/`ldloca` reads (or addresses), if any.
/// An `ldloca` counts: taking a local's address reads (and may later write) it.
fn local_loaded(insn: &Instruction) -> Option<u16> {
    match insn.local_access() {
        Some((SlotAccess::Load | SlotAccess::Address, index)) => Some(index),
        _ => None,
    }
}

/// The local slot a `stloc`/`stloc.N` assigns, if any.
fn local_stored(insn: &Instruction) -> Option<u16> {
    match insn.local_access() {
        Some((SlotAccess::Store, index)) => Some(index),
        _ => None,
    }
}

/// Adds `by` to every branch/switch target *index* of `instr`, to account for a
/// prepended prologue. Non-branch instructions are left untouched.
fn shift_targets(instr: &mut VmInstr, by: u32) {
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
        | VmInstr::BltUn(t) => *t += by,
        VmInstr::Switch(targets) => {
            for t in targets {
                *t += by;
            }
        }
        // Every instruction that carries no branch/switch target: nothing to
        // shift. Named in full (no wildcard) so a new target-carrying opcode is
        // a compile error here rather than a silently un-shifted branch.
        instr if is_non_target(instr) => {}
        other => unreachable!("unhandled instruction in shift_targets: {other:?}"),
    }
}

/// Whether `instr` carries no branch/switch target index — the instructions
/// [`shift_targets`] and [`retarget`] leave untouched. Listing every variant
/// (rather than a wildcard) makes adding a new target-carrying opcode a
/// compile error, so it can't slip through unshifted or unretargeted.
fn is_non_target(instr: &VmInstr) -> bool {
    match instr {
        VmInstr::Br(_)
        | VmInstr::Brtrue(_)
        | VmInstr::Brfalse(_)
        | VmInstr::Beq(_)
        | VmInstr::BneUn(_)
        | VmInstr::Bge(_)
        | VmInstr::BgeUn(_)
        | VmInstr::Bgt(_)
        | VmInstr::BgtUn(_)
        | VmInstr::Ble(_)
        | VmInstr::BleUn(_)
        | VmInstr::Blt(_)
        | VmInstr::BltUn(_)
        | VmInstr::Switch(_) => false,
        VmInstr::Nop
        | VmInstr::Pop
        | VmInstr::Dup
        | VmInstr::LdNull
        | VmInstr::LdcI4(_)
        | VmInstr::LdcI8(_)
        | VmInstr::LdcR4(_)
        | VmInstr::LdcR8(_)
        | VmInstr::Ldarg(_)
        | VmInstr::Starg(_)
        | VmInstr::Ldloc(_)
        | VmInstr::Stloc(_)
        | VmInstr::Add
        | VmInstr::Sub
        | VmInstr::Mul
        | VmInstr::Div
        | VmInstr::DivUn
        | VmInstr::Rem
        | VmInstr::RemUn
        | VmInstr::And
        | VmInstr::Or
        | VmInstr::Xor
        | VmInstr::Shl
        | VmInstr::Shr
        | VmInstr::ShrUn
        | VmInstr::Neg
        | VmInstr::Not
        | VmInstr::ConvI4
        | VmInstr::ConvI8
        | VmInstr::ConvU4
        | VmInstr::ConvU8
        | VmInstr::ConvU1
        | VmInstr::ConvU2
        | VmInstr::ConvR4
        | VmInstr::ConvR8
        | VmInstr::ConvRUn
        | VmInstr::Ceq
        | VmInstr::Cgt
        | VmInstr::CgtUn
        | VmInstr::Clt
        | VmInstr::CltUn
        | VmInstr::Call { .. }
        | VmInstr::Ldfld(_)
        | VmInstr::Stfld(_)
        | VmInstr::Ldsfld(_)
        | VmInstr::Stsfld(_)
        | VmInstr::Ldstr(_)
        | VmInstr::Ret => true,
    }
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
        instr if is_non_target(instr) => {}
        other => unreachable!("unhandled instruction in retarget: {other:?}"),
    }
    Ok(())
}

/// Translates one CIL instruction to a [`VmInstr`], branch targets kept as
/// instruction indices (resolved to offsets later).
fn translate(insn: &Instruction, tables: &mut Tables) -> Result<VmInstr, CompileError> {
    use OpCode as O;
    // Decode through the general form, so each operation is handled once
    // regardless of the compact encoding it used in the source (`ldc.i4.0`,
    // `ldloc.2`, `br.s`, ...): `simplify_macro` spells out the implied operand
    // and maps the opcode to its long form.
    let mut general = insn.clone();
    general.simplify_macro();
    let insn = &general;
    let op = insn.opcode;
    Ok(match op {
        // calls, object creation
        O::Call | O::Callvirt | O::Newobj => return call(insn, tables),
        // instance field load, string literal
        O::Ldfld => {
            let tok = field_token(insn)?;
            let idx = push_index(&mut tables.fields, tok)?;
            VmInstr::Ldfld(idx)
        }
        O::Stfld => {
            let tok = field_token(insn)?;
            let idx = push_index(&mut tables.fields, tok)?;
            VmInstr::Stfld(idx)
        }
        O::Ldsfld => {
            let tok = field_token(insn)?;
            let idx = push_index(&mut tables.fields, tok)?;
            VmInstr::Ldsfld(idx)
        }
        O::Stsfld => {
            let tok = field_token(insn)?;
            let idx = push_index(&mut tables.fields, tok)?;
            VmInstr::Stsfld(idx)
        }
        O::Ldstr => {
            let s = match &insn.operand {
                Operand::String(s) => s.clone(),
                _ => return Err(CompileError::BadOperand(op)),
            };
            let idx = push_index(&mut tables.strings, s)?;
            VmInstr::Ldstr(idx)
        }

        // stack
        O::Nop => VmInstr::Nop,
        O::Pop => VmInstr::Pop,
        O::Dup => VmInstr::Dup,
        O::Ldnull => VmInstr::LdNull,

        // integer constants
        O::Ldc_I4 => VmInstr::LdcI4(int32(insn)?),
        O::Ldc_I8 => VmInstr::LdcI8(int64(insn)?),
        // float literals: carried as their IEEE bit pattern.
        O::Ldc_R4 => VmInstr::LdcR4(float32(insn)?.to_bits() as i32),
        O::Ldc_R8 => VmInstr::LdcR8(float64(insn)?.to_bits() as i64),

        // conversions (polymorphic over the source's int/long/float type)
        O::Conv_I4 => VmInstr::ConvI4,
        O::Conv_I8 => VmInstr::ConvI8,
        O::Conv_U4 => VmInstr::ConvU4,
        O::Conv_U8 => VmInstr::ConvU8,
        O::Conv_U1 => VmInstr::ConvU1,
        O::Conv_U2 => VmInstr::ConvU2,
        O::Conv_R4 => VmInstr::ConvR4,
        O::Conv_R8 => VmInstr::ConvR8,
        O::Conv_R_Un => VmInstr::ConvRUn,

        // arguments
        O::Ldarg => VmInstr::Ldarg(arg(insn)?),
        O::Starg => VmInstr::Starg(arg(insn)?),

        // locals
        O::Ldloc => VmInstr::Ldloc(local(insn)?),
        O::Stloc => VmInstr::Stloc(local(insn)?),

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
        O::Br => VmInstr::Br(target(insn)?),
        O::Brtrue => VmInstr::Brtrue(target(insn)?),
        O::Brfalse => VmInstr::Brfalse(target(insn)?),
        O::Beq => VmInstr::Beq(target(insn)?),
        O::Bne_Un => VmInstr::BneUn(target(insn)?),
        O::Bge => VmInstr::Bge(target(insn)?),
        O::Bge_Un => VmInstr::BgeUn(target(insn)?),
        O::Bgt => VmInstr::Bgt(target(insn)?),
        O::Bgt_Un => VmInstr::BgtUn(target(insn)?),
        O::Ble => VmInstr::Ble(target(insn)?),
        O::Ble_Un => VmInstr::BleUn(target(insn)?),
        O::Blt => VmInstr::Blt(target(insn)?),
        O::Blt_Un => VmInstr::BltUn(target(insn)?),
        O::Switch => VmInstr::Switch(switch_targets(insn)?),

        O::Ret => VmInstr::Ret,

        other => return Err(CompileError::Unsupported(other)),
    })
}

/// Translates a `call`/`callvirt`/`newobj`, recording its target in
/// `tables.methods` and emitting a [`VmInstr::Call`].
fn call(insn: &Instruction, tables: &mut Tables) -> Result<VmInstr, CompileError> {
    let op = insn.opcode;
    let tok = token(insn)?;
    let sig = tok.method_sig().ok_or(CompileError::UnsupportedCall(op))?;
    // Reflection can't pass by-ref/out/pointer args or varargs.
    if !sig.varargs.is_empty()
        || sig
            .params
            .iter()
            .any(|p| matches!(p.unmodified(), TypeSig::ByRef(_) | TypeSig::Ptr(_)))
    {
        return Err(CompileError::UnsupportedCall(op));
    }
    // The interpreter dispatches every target through `MethodBase.Invoke`, which
    // always dispatches virtually. A non-virtual `call` to a virtual method —
    // the `base.M()` idiom chief among them — would thus be turned into a
    // virtual call, usually recursing forever, so it is not modeled.
    if op == OpCode::Call && non_virtual_call_is_unsafe(&tok, &sig) {
        return Err(CompileError::UnsupportedCall(op));
    }
    // Every argument and the result cross the reflection boundary as the VM's
    // boxed ABI type (Int32/Int64/Single/Double/reference). A parameter or
    // (non-void, non-newobj) return of a narrow/unsigned integer, enum or struct
    // would require an exact-typed box the VM never makes, so it is not modeled.
    // A `newobj` result is the constructed reference, which always round-trips.
    if !sig.params.iter().all(reflection_round_trips)
        || (op != OpCode::Newobj && !sig.ret.is_void() && !reflection_round_trips(&sig.ret))
    {
        return Err(CompileError::UnsupportedCall(op));
    }
    let argc = u8::try_from(sig.params.len()).map_err(|_| CompileError::UnsupportedCall(op))?;
    let newobj = op == OpCode::Newobj;
    let mut flags = 0u8;
    if newobj {
        flags |= call_flags::PUSH_RESULT | call_flags::IS_CTOR;
    } else {
        if sig.has_this() {
            flags |= call_flags::HAS_THIS;
        }
        if !sig.ret.is_void() {
            flags |= call_flags::PUSH_RESULT;
        }
    }
    let method = push_index(&mut tables.methods, tok.clone())?;
    Ok(VmInstr::Call {
        method,
        argc,
        flags,
    })
}

/// Whether a non-virtual `call` to `tok` cannot be faithfully modeled by the
/// interpreter's virtual `MethodBase.Invoke`.
///
/// For an in-module method the virtual/final flags are visible, so only a
/// genuinely virtual (and non-sealed) target is rejected. For an external
/// (`MemberRef`) or generic-instance (`MethodSpec`) target the flags are not
/// visible here; a static call is never virtual and stays modeled, but a
/// non-virtual instance call might be a `base` call to a virtual method, so it
/// is conservatively rejected.
fn non_virtual_call_is_unsafe(tok: &MemberToken, sig: &MethodSig) -> bool {
    match tok {
        MemberToken::Method(m) => {
            let flags = m.get().flags;
            flags.contains(MethodFlags::Virtual) && !flags.contains(MethodFlags::Final)
        }
        MemberToken::MemberRef(_) | MemberToken::MethodSpec(_) => sig.has_this(),
        MemberToken::TypeDef(_)
        | MemberToken::TypeRef(_)
        | MemberToken::TypeSpec(_)
        | MemberToken::Field(_) => false,
    }
}

/// Whether a value of `ty` round-trips through the VM's reflection boundary
/// without a narrowing coercion. The interpreter passes arguments to, and
/// receives results and field values from, reflection as the boxes the VM uses
/// — `Int32`, `Int64`, `Single`, `Double`, or a reference. A narrow or unsigned
/// integer, enum, or struct would need an exact-typed box the VM never produces
/// (and reflection does not coerce for it), so members touching such a type are
/// left unmodeled rather than throwing ArgumentException/InvalidCastException at
/// run time.
fn reflection_round_trips(ty: &TypeSig) -> bool {
    use PrimitiveType as P;
    match ty.unmodified() {
        TypeSig::Primitive(p) => {
            matches!(p, P::I4 | P::I8 | P::R4 | P::R8 | P::String | P::Object)
        }
        TypeSig::Class(_) | TypeSig::SzArray(_) | TypeSig::Array { .. } => true,
        TypeSig::GenericInst { generic, .. } => {
            matches!(generic.unmodified(), TypeSig::Class(_))
        }
        _ => false,
    }
}

/// The declared type of a field operand, if the token carries one.
fn field_type(tok: &MemberToken) -> Option<TypeSig> {
    match tok {
        MemberToken::Field(f) => Some(f.get().signature.ty.clone()),
        MemberToken::MemberRef(m) => match &m.get().signature {
            MemberRefSig::Field(f) => Some(f.ty.clone()),
            MemberRefSig::Method(_) => None,
        },
        _ => None,
    }
}

/// The field token of a `ldfld`/`stfld`/`ldsfld`/`stsfld`, rejecting one whose
/// field type does not [`reflection_round_trips`].
fn field_token(insn: &Instruction) -> Result<MemberToken, CompileError> {
    let tok = token(insn)?;
    match field_type(&tok) {
        Some(ty) if !reflection_round_trips(&ty) => Err(CompileError::UnsupportedCall(insn.opcode)),
        _ => Ok(tok),
    }
}

/// Appends `value` to `table` and returns its `u16` index, or an overflow
/// error if the table has 65536 entries already.
fn push_index<T>(table: &mut Vec<T>, value: T) -> Result<u16, CompileError> {
    let idx = u16::try_from(table.len()).map_err(|_| CompileError::BadTarget(table.len()))?;
    table.push(value);
    Ok(idx)
}

/// The `MemberToken` operand of a call/field instruction.
fn token(insn: &Instruction) -> Result<MemberToken, CompileError> {
    match &insn.operand {
        Operand::Token(t) => Ok(t.clone()),
        _ => Err(CompileError::BadOperand(insn.opcode)),
    }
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

fn float32(insn: &Instruction) -> Result<f32, CompileError> {
    match insn.operand {
        Operand::Float32(v) => Ok(v),
        _ => Err(CompileError::BadOperand(insn.opcode)),
    }
}

fn float64(insn: &Instruction) -> Result<f64, CompileError> {
    match insn.operand {
        Operand::Float64(v) => Ok(v),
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
        let bc = compile(&body, 0, &mut Tables::default()).unwrap();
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
        let bc = compile(&body, 0, &mut Tables::default()).unwrap();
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
    fn ldstr_fills_the_string_table() {
        let body = Emitter::build(|e| {
            e.ldstr("hi");
            e.op(OpCode::Pop);
            e.ret();
        });
        let mut tables = Tables::default();
        let bc = compile(&body, 0, &mut tables).unwrap();
        assert_eq!(decode(&bc)[0], VmInstr::Ldstr(0));
        assert_eq!(tables.strings, ["hi"]);
    }

    #[test]
    fn a_static_call_fills_the_method_table() {
        use hao::dotnet::module::{Module, ModuleKind, TargetRuntime};
        use hao::prelude::well_known::SystemType;
        use hao::prelude::*;
        let mut m = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = m.corlib_type(SystemType::Object).unwrap();
        let prog = m.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "P",
            Some(object),
        ));
        // static int Id(int x) => x;
        let id = prog.add_method(Method::public_static(
            "Id",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        ));
        // int Caller(int x) => Id(x);
        let body = Emitter::build(|e| {
            e.ldarg(0).emit(Instruction::call(id.clone())).ret();
        });
        let mut tables = Tables::default();
        let bc = compile(&body, 0, &mut tables).unwrap();
        assert_eq!(
            decode(&bc)[1],
            VmInstr::Call {
                method: 0,
                argc: 1,
                flags: super::super::isa::call_flags::PUSH_RESULT,
            }
        );
        assert_eq!(tables.methods.len(), 1);
    }

    #[test]
    fn a_byref_parameter_call_is_unsupported() {
        use hao::dotnet::module::{Module, ModuleKind, TargetRuntime};
        use hao::prelude::well_known::SystemType;
        use hao::prelude::*;
        let mut m = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = m.corlib_type(SystemType::Object).unwrap();
        let prog = m.add_type(TypeDef::new(
            TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "P",
            Some(object),
        ));
        // static void Out(ref int x);
        let out = prog.add_method(Method::public_static(
            "Out",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![TypeSig::ByRef(Box::new(TypeSig::INT32))],
            ),
        ));
        let body = Emitter::build(|e| {
            e.emit(Instruction::call(out.clone())).ret();
        });
        assert!(!supported(&body));
    }

    #[test]
    fn unsupported_opcode_is_rejected() {
        // ldarg.0 is in the modeled subset.
        let body = Emitter::build(|e| {
            e.op(OpCode::Ldarg_0);
            e.ret();
        });
        assert!(supported(&body));

        let body2 = Emitter::build(|e| {
            e.op(OpCode::Ldlen); // arrays are not yet modeled
            e.ret();
        });
        assert!(!supported(&body2));
        assert_eq!(
            compile(&body2, 0, &mut Tables::default()),
            Err(CompileError::Unsupported(OpCode::Ldlen))
        );
    }
}
