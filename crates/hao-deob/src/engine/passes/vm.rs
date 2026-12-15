//! Devirtualizer for hao-obf's VM protection — a best-effort inverse, built by
//! **analysis** of an emitted interpreter, not by importing hao-obf.
//!
//! hao-obf virtualizes static `int(int…)` methods into a shared bytecode blob
//! interpreted by an emitted `HaoVm` type, replacing each original body with a
//! thin stub that calls `HaoVm.Run(methodId, args)`. This pass recovers the
//! original CIL statically, without running the interpreter, and without any
//! Cargo dependency on hao-obf — the bytecode format is reverse-engineered in
//! [`super::vm_isa`] and this pass decodes with that local model. The two crates
//! are independent adversaries: if a hao-obf build changes the VM encoding, this
//! pass is allowed to fall behind until re-analyzed.
//!
//! 1. [`find_haovm`] recognizes the interpreter by its **observable surface**: a
//!    static, empty-namespace type named `HaoVm` with a `Run` method and a
//!    `.cctor` that builds the `Code`/`OpMap`/`Entries` and
//!    `Methods`/`Fields`/`Strings` tables. It deliberately does *not* key on the
//!    `Stack`/`Sp` fields (an interpreter may keep those as per-invocation
//!    locals rather than static fields).
//! 2. [`recover_tables`] statically reads the `.cctor` to recover the encrypted
//!    blob bytes, the LCG `key`, the `OpMap` tag-inverse table, the `Entries`
//!    offsets, and the method/field/string operand tables (the `Methods`/
//!    `Fields` tokens come straight off the `ldtoken` operands). The `OpMap`
//!    recovered here *is* the per-build opcode permutation, read by analysis.
//! 3. The blob is decrypted with [`lcg_decrypt`] and decoded per method with
//!    [`decode_all_with`] (driven by the recovered [`TagPermutation`]); [`lift`]
//!    turns each [`VmInstr`] back into CIL, and the recovered body is restored
//!    onto its stub method.
//!
//! The leftover `HaoVm` type is then unreferenced (every stub now runs real
//! code) and removed by the dead-type cleanup.
//!
//! **Coverage.** [`lift_one`] carries a `V::…` arm for every [`VmInstr`] the
//! local model decodes: the integer core — 32- *and* 64-bit (`ldc.i4`/`ldc.i8`,
//! `conv.*`, and arithmetic/bitwise/compare/branch opcodes), method calls,
//! `ldstr`, and field access — instance (`ldfld`) and static
//! (`ldsfld`/`stsfld`). Because the VM is type-erased (one `Add` serves both
//! widths), [`infer_local_types`] abstractly interprets the lifted stream to
//! give each local its CIL width (`int32`/`int64`); a slot is `int64` only if a
//! `long` is provably stored into it, so references (which are not re-typed)
//! keep their historic `int32` slot.
//!
//! **Not yet handled:** floating point, arrays (`newarr`/`ldelem`/`stelem`/
//! `ldlen`), `ldflda`/`stfld`, `box`/`unbox`, and exception regions. An emitted
//! method that uses any of these decodes to an unknown tag (or a [`VmInstr`]
//! with no `lift_one` arm) and is left virtualized rather than mis-lifted.

use std::collections::HashMap;

use super::vm_isa::{
    call_flags, decode_all_with, lcg_decrypt, TagPermutation, VmInstr, OPCODE_COUNT,
};
use crate::prelude::*;
use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::il::{Const, EmitLabel, Emitter};
use hao::dotnet::signature::TypeSig;

/// Recovered contents of the `HaoVm` type's `.cctor`, everything the lifter needs
/// to turn the blob back into CIL.
struct VmTables {
    /// The bytecode blob as stored in `Code` — still LCG-encrypted.
    code: Vec<u8>,
    /// The LCG keystream seed the `.cctor` decrypts `Code` with.
    key: i32,
    /// `OpMap[tag] = canonical opcode` — the per-build tag permutation's inverse.
    opmap: [u8; OPCODE_COUNT],
    /// `Entries[methodId]` — the blob offset each virtualized method starts at.
    entries: Vec<u32>,
    /// `Methods[i]` — the call/newobj target tokens.
    methods: Vec<MemberToken>,
    /// `Fields[i]` — the `ldfld` field tokens.
    fields: Vec<MemberToken>,
    /// `Strings[i]` — the `ldstr` literals.
    strings: Vec<String>,
}

/// Devirtualizes every method hao-obf's VM protection virtualized, restoring the
/// original CIL onto each stub. A no-op (returns 0) on a module with no `HaoVm`
/// interpreter. The now-dead `HaoVm` type is left for the scaffolding cleanup.
pub fn devirtualize(module: &mut Module) -> Result<usize> {
    let Some(haovm) = find_haovm(module) else {
        return Ok(0);
    };
    let Some(tables) = recover_tables(&haovm) else {
        return Ok(0);
    };

    let perm = TagPermutation::from_inverse_table(tables.opmap);
    let blob = lcg_decrypt(&tables.code, tables.key);

    let mut count = 0;
    for (id, method) in find_stubs(module) {
        let Some(&start) = tables.entries.get(id as usize) else {
            continue;
        };
        let end = tables
            .entries
            .get(id as usize + 1)
            .copied()
            .unwrap_or(blob.len() as u32);
        let slice = blob
            .get(start as usize..end as usize)
            .ok_or_else(|| Error::Deob(format!("vm: method {id} blob range out of bounds")))?;
        let decoded = decode_all_with(slice, &perm)
            .map_err(|e| Error::Deob(format!("vm: decoding method {id} failed: {e}")))?;
        let body = lift(&decoded, start, &tables)?;
        method.get_mut().body = Some(body);
        count += 1;
    }
    Ok(count)
}

/// The `HaoVm` interpreter type, recognized by its stable surface: an
/// empty-namespace static type named `HaoVm` with a `Run` method and a `.cctor`.
/// Intentionally independent of the `Stack`/`Sp` fields.
fn find_haovm(module: &Module) -> Option<Entry<TypeDef>> {
    module.all_types().into_iter().find(|t| {
        let td = t.get();
        td.namespace.is_empty()
            && td.name == "HaoVm"
            && td.methods.iter().any(|m| m.get().name == "Run")
            && td.methods.iter().any(|m| m.get().is_cctor())
    })
}

/// Statically evaluates the `HaoVm` `.cctor` into its [`VmTables`], mirroring
/// `interp_emit`'s cctor emit. Returns `None` if a required table is missing.
fn recover_tables(haovm: &Entry<TypeDef>) -> Option<VmTables> {
    let cctor = haovm
        .get()
        .methods
        .iter()
        .find(|m| m.get().is_cctor())
        .cloned()?;
    let cctor = cctor.get();
    let body = cctor.body.as_ref()?;
    let instrs = &body.instructions;

    let code: Vec<u8> = byte_array(instrs, "Code")?;
    let opmap_vec = byte_array(instrs, "OpMap")?;
    let opmap: [u8; OPCODE_COUNT] = opmap_vec.try_into().ok()?;
    let entries: Vec<u32> = int_array(instrs, "Entries")?
        .into_iter()
        .map(|v| v as u32)
        .collect();
    let methods = token_array(instrs, "Methods")?;
    let fields = token_array(instrs, "Fields")?;
    let strings = string_array(instrs, "Strings")?;
    let key = recover_key(instrs)?;

    Some(VmTables {
        code,
        key,
        opmap,
        entries,
        methods,
        fields,
        strings,
    })
}

/// The slice of `.cctor` instructions that fills the array stored into static
/// field `field_name`: from just after the array's `newarr` up to (not
/// including) its `stsfld`. Each table is built `newarr …; (dup; …; stelem)*;
/// stsfld F`, and the one non-array region in between (the in-place `Code`
/// decrypt loop) contains no `newarr`, so the nearest preceding `newarr` always
/// opens the right array.
fn fill_region<'a>(instrs: &'a [Instruction], field_name: &str) -> Option<&'a [Instruction]> {
    let stsfld = instrs
        .iter()
        .position(|i| i.opcode == OpCode::Stsfld && field_named(i, field_name))?;
    let newarr = instrs[..stsfld]
        .iter()
        .rposition(|i| i.opcode == OpCode::Newarr)?;
    Some(&instrs[newarr + 1..stsfld])
}

/// The `dup`-delimited element groups of an array fill region. Each group is
/// `[dup, ldc idx, <value…>, stelem*]`.
fn element_groups(region: &[Instruction]) -> Vec<&[Instruction]> {
    let starts: Vec<usize> = region
        .iter()
        .enumerate()
        .filter(|(_, i)| i.opcode == OpCode::Dup)
        .map(|(k, _)| k)
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(k, &s)| {
            let end = starts.get(k + 1).copied().unwrap_or(region.len());
            &region[s..end]
        })
        .collect()
}

/// Reads a `byte[]` table (`Code`, `OpMap`): the value in each group is the
/// `ldc.i4` stored by `stelem.i1`.
fn byte_array(instrs: &[Instruction], field: &str) -> Option<Vec<u8>> {
    let region = fill_region(instrs, field)?;
    element_groups(region)
        .into_iter()
        .map(|g| group_i4(g).map(|v| v as u8))
        .collect()
}

/// Reads an `int[]` table (`Entries`).
fn int_array(instrs: &[Instruction], field: &str) -> Option<Vec<i32>> {
    let region = fill_region(instrs, field)?;
    element_groups(region).into_iter().map(group_i4).collect()
}

/// Reads a `string[]` table (`Strings`): the `ldstr` literal in each group.
fn string_array(instrs: &[Instruction], field: &str) -> Option<Vec<String>> {
    let region = fill_region(instrs, field)?;
    element_groups(region)
        .into_iter()
        .map(|g| {
            g.iter().find_map(|i| match &i.operand {
                Operand::String(s) if i.opcode == OpCode::Ldstr => Some(s.clone()),
                _ => None,
            })
        })
        .collect()
}

/// Reads a token table (`Methods`, `Fields`): each group is `dup; ldc idx;
/// ldtoken member; ldtoken type; call GetXFromHandle; stelem.ref`, so the value
/// is the first `ldtoken` operand (the member itself).
fn token_array(instrs: &[Instruction], field: &str) -> Option<Vec<MemberToken>> {
    let region = fill_region(instrs, field)?;
    element_groups(region)
        .into_iter()
        .map(|g| {
            g.iter().find_map(|i| match &i.operand {
                Operand::Token(t) if i.opcode == OpCode::Ldtoken => Some(t.clone()),
                _ => None,
            })
        })
        .collect()
}

/// The `ldc.i4` value an element group stores (the one right before its
/// `stelem`, i.e. the last constant in the group — the first `ldc.i4` is the
/// index).
fn group_i4(group: &[Instruction]) -> Option<i32> {
    group.iter().rev().find_map(|i| match i.const_value() {
        Some(Const::I4(v)) => Some(v),
        _ => None,
    })
}

/// Recovers the LCG `key` the `.cctor` seeds the `Code` decrypt loop with. The
/// loop masks the state local with `& 0xff`, so the `ldloc state` feeding that
/// `and` pins the state local; the key is the constant stored into it before the
/// loop (`ldc.i4 key; stloc state`).
fn recover_key(instrs: &[Instruction]) -> Option<i32> {
    let state = instrs.windows(3).find_map(|w| {
        (is_i4(&w[1], 0xff) && w[2].opcode == OpCode::And).then(|| loaded_local(&w[0]))?
    })?;
    instrs.windows(2).find_map(|w| {
        let k = match w[0].const_value() {
            Some(Const::I4(v)) => v,
            _ => return None,
        };
        (stored_local(&w[1]) == Some(state)).then_some(k)
    })
}

/// Every virtualized-method stub, as `(methodId, method)`. A stub calls
/// `HaoVm.Run` and begins with `ldc.i4 <methodId>` (the stub shape from
/// `stub::install`).
fn find_stubs(module: &Module) -> Vec<(i32, Entry<Method>)> {
    module
        .all_methods()
        .into_iter()
        .filter_map(|m| {
            let (is_stub, id) = {
                let md = m.get();
                let body = md.body.as_ref()?;
                let is_stub = body.instructions.iter().any(calls_run);
                let id = match body.instructions.first().and_then(|i| i.const_value()) {
                    Some(Const::I4(v)) => v,
                    _ => return None,
                };
                (is_stub, id)
            };
            is_stub.then_some((id, m))
        })
        .collect()
}

/// Whether `insn` calls `HaoVm.Run`.
fn calls_run(insn: &Instruction) -> bool {
    insn.callee().is_some_and(|t| {
        t.name() == "Run" && t.declaring_type().is_some_and(|d| d.full_name() == "HaoVm")
    })
}

/// Lifts a decoded method's VM bytecode back to a CIL [`MethodBody`] — the 1:1
/// inverse of the compiler's `translate`. `start` is the method's base offset in
/// the blob, so a branch's absolute blob-offset operand maps to the local
/// instruction it targets.
fn lift(decoded: &[(u32, VmInstr)], start: u32, tables: &VmTables) -> Result<MethodBody> {
    // Absolute blob offset -> instruction index within this method.
    let offset_to_index: HashMap<u32, usize> = decoded
        .iter()
        .enumerate()
        .map(|(i, (at, _))| (start + at, i))
        .collect();
    let n = decoded.len();

    // Locals: declare max-index-plus-one slots. The modeled value types are
    // int32 and int64, so infer each slot's width (`int`/`long`) by abstract
    // interpretation of the lifted stream; anything that isn't provably a long
    // falls back to `int32` (the historic behavior).
    let num_locals = decoded
        .iter()
        .filter_map(|(_, vm)| match vm {
            VmInstr::Ldloc(n) | VmInstr::Stloc(n) => Some(*n as usize + 1),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let local_types = infer_local_types(decoded, start, tables, num_locals);

    let mut e = Emitter::new();
    for kind in &local_types {
        e.declare_local(match kind {
            Abt::I64 => TypeSig::INT64,
            _ => TypeSig::INT32,
        });
    }
    let labels: Vec<EmitLabel> = (0..n).map(|_| e.label()).collect();
    let end = e.label();
    let target = |abs: u32| -> EmitLabel {
        match offset_to_index.get(&abs) {
            Some(&i) => labels[i],
            None => end,
        }
    };

    for (i, (_, vm)) in decoded.iter().enumerate() {
        e.mark(labels[i]);
        lift_one(&mut e, vm, &target, tables)?;
    }
    e.mark(end);
    Ok(e.finish())
}

/// The CIL stack width of a value, for local-type inference. The VM models two
/// integer widths; a value that isn't provably a `long` is treated as `I32` (so
/// references, which the devirtualizer does not yet re-type, keep their historic
/// `int32` slot).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Abt {
    I32,
    I64,
}

impl Abt {
    /// The result width of a binary arithmetic op: `long` if either operand is.
    fn widen(self, other: Abt) -> Abt {
        if self == Abt::I64 || other == Abt::I64 {
            Abt::I64
        } else {
            Abt::I32
        }
    }
}

/// The width of a `TypeSig`: `long`/`ulong` are 64-bit, everything else is
/// treated as 32-bit (the only widths the VM distinguishes).
fn abt_of_typesig(ty: &TypeSig) -> Abt {
    use hao::dotnet::signature::PrimitiveType as P;
    match ty {
        TypeSig::Primitive(P::I8) | TypeSig::Primitive(P::U8) => Abt::I64,
        _ => Abt::I32,
    }
}

/// The width of a field operand's type (for `ldfld`/`ldsfld`).
fn field_abt(tok: &MemberToken) -> Abt {
    use hao::dotnet::signature::MemberRefSig;
    let ty = match tok {
        MemberToken::Field(f) => Some(f.get().signature.ty.clone()),
        MemberToken::MemberRef(m) => match &m.get().signature {
            MemberRefSig::Field(fs) => Some(fs.ty.clone()),
            _ => None,
        },
        _ => None,
    };
    ty.map(|t| abt_of_typesig(&t)).unwrap_or(Abt::I32)
}

/// The width of a call target's return type.
fn call_result_abt(tok: &MemberToken) -> Abt {
    tok.method_sig()
        .map(|s| abt_of_typesig(&s.ret))
        .unwrap_or(Abt::I32)
}

/// Applies one [`VmInstr`]'s stack effect to `stack`, recording the width of any
/// value stored into a local. Returns `(fall_through, branch_target_offsets)`.
fn transfer(
    stack: &mut Vec<Abt>,
    vm: &VmInstr,
    tables: &VmTables,
    locals: &mut [Abt],
) -> (bool, Vec<u32>) {
    use VmInstr as V;
    let pop = |s: &mut Vec<Abt>| s.pop().unwrap_or(Abt::I32);
    match vm {
        V::Nop => {}
        V::Pop => {
            pop(stack);
        }
        V::Dup => {
            let t = *stack.last().unwrap_or(&Abt::I32);
            stack.push(t);
        }
        // A null reference is modeled as `int32` for slot purposes (references are
        // not re-typed; this matches the historic all-`int32` behavior).
        V::LdNull => stack.push(Abt::I32),
        V::LdcI4(_) => stack.push(Abt::I32),
        V::LdcI8(_) => stack.push(Abt::I64),
        V::Ldarg(_) => stack.push(Abt::I32), // outer signature is int(int…)
        V::Starg(_) => {
            pop(stack);
        }
        V::Ldloc(n) => stack.push(*locals.get(*n as usize).unwrap_or(&Abt::I32)),
        V::Stloc(n) => {
            let t = pop(stack);
            if let Some(slot) = locals.get_mut(*n as usize) {
                *slot = slot.widen(t);
            }
        }
        // Binary arithmetic/bitwise: result width is the wider operand's.
        V::Add
        | V::Sub
        | V::Mul
        | V::Div
        | V::DivUn
        | V::Rem
        | V::RemUn
        | V::And
        | V::Or
        | V::Xor => {
            let b = pop(stack);
            let a = pop(stack);
            stack.push(a.widen(b));
        }
        // Shifts: the count (int32) is discarded; the result width is the value's.
        V::Shl | V::Shr | V::ShrUn => {
            pop(stack);
            let a = pop(stack);
            stack.push(a);
        }
        V::Neg | V::Not => {
            let a = pop(stack);
            stack.push(a);
        }
        // Conversions push their target width.
        V::ConvI4 | V::ConvU4 | V::ConvU1 | V::ConvU2 => {
            pop(stack);
            stack.push(Abt::I32);
        }
        V::ConvI8 | V::ConvU8 => {
            pop(stack);
            stack.push(Abt::I64);
        }
        // Comparisons push a 0/1 int32.
        V::Ceq | V::Cgt | V::CgtUn | V::Clt | V::CltUn => {
            pop(stack);
            pop(stack);
            stack.push(Abt::I32);
        }
        V::Br(t) => return (false, vec![*t]),
        V::Brtrue(t) | V::Brfalse(t) => {
            pop(stack);
            return (true, vec![*t]);
        }
        V::Beq(t)
        | V::BneUn(t)
        | V::Bge(t)
        | V::BgeUn(t)
        | V::Bgt(t)
        | V::BgtUn(t)
        | V::Ble(t)
        | V::BleUn(t)
        | V::Blt(t)
        | V::BltUn(t) => {
            pop(stack);
            pop(stack);
            return (true, vec![*t]);
        }
        V::Switch(ts) => {
            pop(stack);
            return (true, ts.clone());
        }
        V::Ret => {
            pop(stack);
            return (false, vec![]);
        }
        V::Call {
            method,
            argc,
            flags,
        } => {
            for _ in 0..*argc {
                pop(stack);
            }
            if flags & call_flags::HAS_THIS != 0 {
                pop(stack);
            }
            if flags & call_flags::PUSH_RESULT != 0 {
                let width = if flags & call_flags::IS_CTOR != 0 {
                    Abt::I32 // a constructed reference
                } else {
                    tables
                        .methods
                        .get(*method as usize)
                        .map(call_result_abt)
                        .unwrap_or(Abt::I32)
                };
                stack.push(width);
            }
        }
        V::Ldfld(n) => {
            pop(stack);
            let w = tables
                .fields
                .get(*n as usize)
                .map(field_abt)
                .unwrap_or(Abt::I32);
            stack.push(w);
        }
        V::Ldsfld(n) => {
            let w = tables
                .fields
                .get(*n as usize)
                .map(field_abt)
                .unwrap_or(Abt::I32);
            stack.push(w);
        }
        V::Stsfld(_) => {
            pop(stack);
        }
        // A string literal is a reference, modeled as int32 for slot purposes.
        V::Ldstr(_) => stack.push(Abt::I32),
    }
    (true, vec![])
}

/// Merges `incoming` into `existing` element-wise; returns the merged stack if it
/// changed, else `None`. Mismatched depths (unbalanced IL) don't merge.
fn merge_stacks(existing: &[Abt], incoming: &[Abt]) -> Option<Vec<Abt>> {
    if existing.len() != incoming.len() {
        return None;
    }
    let merged: Vec<Abt> = existing
        .iter()
        .zip(incoming)
        .map(|(&a, &b)| a.widen(b))
        .collect();
    (merged != existing).then_some(merged)
}

/// Infers each local slot's width (`int32`/`int64`) by abstract interpretation of
/// the decoded stream. A slot is `int64` only if a `long` is provably stored into
/// it; everything else stays `int32`. The outer loop re-runs the stack dataflow
/// until local widths stabilize, so a `ldloc` processed before the `stloc` that
/// widens its slot still gets the widened type.
fn infer_local_types(
    decoded: &[(u32, VmInstr)],
    start: u32,
    tables: &VmTables,
    num_locals: usize,
) -> Vec<Abt> {
    let n = decoded.len();
    let mut locals = vec![Abt::I32; num_locals];
    if n == 0 {
        return locals;
    }
    let off_to_index: HashMap<u32, usize> = decoded
        .iter()
        .enumerate()
        .map(|(i, (at, _))| (start + at, i))
        .collect();

    loop {
        let before = locals.clone();
        let mut entry: Vec<Option<Vec<Abt>>> = vec![None; n];
        entry[0] = Some(Vec::new());
        let mut work = vec![0usize];
        while let Some(i) = work.pop() {
            let Some(mut stack) = entry[i].clone() else {
                continue;
            };
            let (fall_through, targets) = transfer(&mut stack, &decoded[i].1, tables, &mut locals);
            let mut succs: Vec<usize> = Vec::new();
            if fall_through && i + 1 < n {
                succs.push(i + 1);
            }
            for t in targets {
                if let Some(&s) = off_to_index.get(&t) {
                    succs.push(s);
                }
            }
            for s in succs {
                let merged = match &entry[s] {
                    None => Some(stack.clone()),
                    Some(existing) => merge_stacks(existing, &stack),
                };
                if let Some(m) = merged {
                    entry[s] = Some(m);
                    if !work.contains(&s) {
                        work.push(s);
                    }
                }
            }
        }
        if locals == before {
            break;
        }
    }
    locals
}

/// Emits the CIL for one [`VmInstr`].
fn lift_one(
    e: &mut Emitter,
    vm: &VmInstr,
    target: &impl Fn(u32) -> EmitLabel,
    tables: &VmTables,
) -> Result<()> {
    use VmInstr as V;
    // Nullary opcodes that map straight to a CIL opcode.
    if let Some(op) = simple_opcode(vm) {
        e.op(op);
        return Ok(());
    }
    match vm {
        V::Nop => {
            e.op(OpCode::Nop);
        }
        V::Pop => {
            e.pop();
        }
        V::Dup => {
            e.dup();
        }
        V::LdNull => {
            e.ldnull();
        }
        V::LdcI4(v) => {
            e.ldc_i4(*v);
        }
        V::LdcI8(v) => {
            e.ldc_i8(*v);
        }
        V::Ldarg(n) => {
            e.ldarg(*n);
        }
        V::Starg(n) => {
            e.starg(*n);
        }
        V::Ldloc(n) => {
            e.ldloc(*n);
        }
        V::Stloc(n) => {
            e.stloc(*n);
        }
        V::Br(t) => {
            e.branch(OpCode::Br, target(*t));
        }
        V::Brtrue(t) => {
            e.branch(OpCode::Brtrue, target(*t));
        }
        V::Brfalse(t) => {
            e.branch(OpCode::Brfalse, target(*t));
        }
        V::Beq(t) => {
            e.branch(OpCode::Beq, target(*t));
        }
        V::BneUn(t) => {
            e.branch(OpCode::Bne_Un, target(*t));
        }
        V::Bge(t) => {
            e.branch(OpCode::Bge, target(*t));
        }
        V::BgeUn(t) => {
            e.branch(OpCode::Bge_Un, target(*t));
        }
        V::Bgt(t) => {
            e.branch(OpCode::Bgt, target(*t));
        }
        V::BgtUn(t) => {
            e.branch(OpCode::Bgt_Un, target(*t));
        }
        V::Ble(t) => {
            e.branch(OpCode::Ble, target(*t));
        }
        V::BleUn(t) => {
            e.branch(OpCode::Ble_Un, target(*t));
        }
        V::Blt(t) => {
            e.branch(OpCode::Blt, target(*t));
        }
        V::BltUn(t) => {
            e.branch(OpCode::Blt_Un, target(*t));
        }
        V::Switch(ts) => {
            e.switch(ts.iter().map(|&t| target(t)).collect());
        }
        V::Ret => {
            e.ret();
        }
        V::Call { method, flags, .. } => {
            let tok = tables
                .methods
                .get(*method as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: method index {method} out of range")))?;
            if flags & call_flags::IS_CTOR != 0 {
                e.newobj(tok);
            } else if flags & call_flags::HAS_THIS != 0 {
                e.callvirt(tok);
            } else {
                e.call(tok);
            }
        }
        V::Ldfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.ldfld(tok);
        }
        V::Ldsfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.ldsfld(tok);
        }
        V::Stsfld(n) => {
            let tok = tables
                .fields
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: field index {n} out of range")))?;
            e.stsfld(tok);
        }
        V::Ldstr(n) => {
            let s = tables
                .strings
                .get(*n as usize)
                .cloned()
                .ok_or_else(|| Error::Deob(format!("vm: string index {n} out of range")))?;
            e.ldstr(s);
        }
        // Handled by `simple_opcode` above.
        _ => unreachable!("simple opcode not handled by simple_opcode"),
    }
    Ok(())
}

/// The CIL opcode a nullary arithmetic/bitwise/comparison [`VmInstr`] maps to.
fn simple_opcode(vm: &VmInstr) -> Option<OpCode> {
    use VmInstr as V;
    Some(match vm {
        V::Add => OpCode::Add,
        V::Sub => OpCode::Sub,
        V::Mul => OpCode::Mul,
        V::Div => OpCode::Div,
        V::DivUn => OpCode::Div_Un,
        V::Rem => OpCode::Rem,
        V::RemUn => OpCode::Rem_Un,
        V::And => OpCode::And,
        V::Or => OpCode::Or,
        V::Xor => OpCode::Xor,
        V::Shl => OpCode::Shl,
        V::Shr => OpCode::Shr,
        V::ShrUn => OpCode::Shr_Un,
        V::Neg => OpCode::Neg,
        V::Not => OpCode::Not,
        V::ConvI4 => OpCode::Conv_I4,
        V::ConvI8 => OpCode::Conv_I8,
        V::ConvU4 => OpCode::Conv_U4,
        V::ConvU8 => OpCode::Conv_U8,
        V::ConvU1 => OpCode::Conv_U1,
        V::ConvU2 => OpCode::Conv_U2,
        V::Ceq => OpCode::Ceq,
        V::Cgt => OpCode::Cgt,
        V::CgtUn => OpCode::Cgt_Un,
        V::Clt => OpCode::Clt,
        V::CltUn => OpCode::Clt_Un,
        _ => return None,
    })
}

/// Whether `insn` is `stsfld`/`ldsfld`/etc. naming a field with this simple name.
fn field_named(insn: &Instruction, name: &str) -> bool {
    matches!(&insn.operand, Operand::Token(t) if t.name() == name)
}

/// Whether `insn` is `ldc.i4 value`.
fn is_i4(insn: &Instruction, value: i32) -> bool {
    insn.const_value() == Some(Const::I4(value))
}

/// The local index an `ldloc`/`ldloc.s`/`ldloc.N` loads.
fn loaded_local(insn: &Instruction) -> Option<u16> {
    match insn.opcode {
        OpCode::Ldloc_0 => Some(0),
        OpCode::Ldloc_1 => Some(1),
        OpCode::Ldloc_2 => Some(2),
        OpCode::Ldloc_3 => Some(3),
        OpCode::Ldloc | OpCode::Ldloc_S => match insn.operand {
            Operand::Local(i) => Some(i),
            _ => None,
        },
        _ => None,
    }
}

/// The local index a `stloc`/`stloc.s`/`stloc.N` stores into.
fn stored_local(insn: &Instruction) -> Option<u16> {
    match insn.opcode {
        OpCode::Stloc_0 => Some(0),
        OpCode::Stloc_1 => Some(1),
        OpCode::Stloc_2 => Some(2),
        OpCode::Stloc_3 => Some(3),
        OpCode::Stloc | OpCode::Stloc_S => match insn.operand {
            Operand::Local(i) => Some(i),
            _ => None,
        },
        _ => None,
    }
}
