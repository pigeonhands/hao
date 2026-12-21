//! Devirtualizer for hao-obf's VM protection — a best-effort inverse, built by
//! **analysis** of an emitted interpreter, not by importing hao-obf.
//!
//! hao-obf virtualizes static `int(int…)` methods into a shared bytecode blob
//! interpreted by an emitted `HaoVm` type, replacing each original body with a
//! thin stub that calls `HaoVm.Run(methodId, args)`. This pass recovers the
//! original CIL statically, without running the interpreter, and without any
//! Cargo dependency on hao-obf — the bytecode format is reverse-engineered in
//! [`isa`] and this pass decodes with that local model. The two crates
//! are independent adversaries: if a hao-obf build changes the VM encoding, this
//! pass is allowed to fall behind until re-analyzed.
//!
//! 1. [`find_haovm`] recognizes the interpreter by its **observable surface**: a
//!    static, empty-namespace type named `HaoVm` with a `Run` method and a
//!    `.cctor` that builds the `Code`/`OpMap`/`Entries` and
//!    `Methods`/`Fields`/`Strings` tables. The operand stack is not part of
//!    it: an interpreter may keep one in static fields or per call.
//! 2. [`recover_tables`] statically reads the `.cctor` to recover the encrypted
//!    blob bytes, the LCG keystream ([`recover_lcg`] — seed *and* recurrence), the
//!    `OpMap` tag-inverse table, the `Entries` offsets, and the method/field/
//!    string operand tables (the `Methods`/`Fields` tokens come straight off the
//!    `ldtoken` operands). The `OpMap` recovered here *is* the per-build opcode
//!    permutation, read by analysis.
//! 3. [`model::recover_model`] recovers what each canonical opcode *means* from
//!    the interpreter's dispatch `switch` (rather than assuming hao-obf's order),
//!    and the length of the frame header in front of each method's bytecode.
//!    The blob is decrypted, decoded per method with [`model::decode_all`]
//!    (driven by the recovered [`TagPermutation`] and semantics), and [`lift`]
//!    turns each [`VmInstr`] back into CIL, restored onto its stub method.
//!
//! The leftover `HaoVm` type is then unreferenced (every stub now runs real
//! code) and removed by the dead-type cleanup.
//!
//! **Coverage.** [`lift_one`] carries a `V::…` arm for every [`VmInstr`] the
//! local model decodes: the integer core — 32- *and* 64-bit (`ldc.i4`/`ldc.i8`,
//! `conv.*`, and arithmetic/bitwise/compare/branch opcodes), **floating point**
//! (`ldc.r4`/`ldc.r8`, `conv.r4`/`conv.r8`/`conv.r.un`), method calls, `ldstr`,
//! and field access — instance (`ldfld`/`stfld`) and static (`ldsfld`/`stsfld`).
//! Because the VM is type-erased (one `Add` serves every width),
//! [`infer_local_types`] abstractly interprets the lifted stream to give each
//! local its CIL type: `int32`/`int64`/`float32`/`float64` for numbers (a slot
//! widens only when a wider value is provably stored into it), and for
//! references the type stored into it (a string literal, a constructed class,
//! a call result, a field or argument), `object` when paths disagree.
//!
//! **Not yet handled:** arrays (`newarr`/`ldelem`/`stelem`/`ldlen`), `ldflda`,
//! `box`/`unbox`, and exception regions. An emitted method that uses any of
//! these decodes to an unknown tag (or a [`VmInstr`] with no `lift_one` arm) and
//! is left virtualized rather than mis-lifted. Likewise, if any dispatch handler
//! fails to classify ([`model::recover_model`] reports a
//! [`Semantic::Unknown`](model::Semantic::Unknown)), the whole VM is left
//! virtualized — the devirtualizer never acts on an ISA it cannot fully recover.
//!
//! [`recover_lcg`]: tables::recover_lcg
//! [`lift`]: lift::lift
//! [`lift_one`]: lift::lift_one
//! [`infer_local_types`]: local_types::infer_local_types
//! [`VmInstr`]: isa::VmInstr

/// The devirtualizer's own reverse-engineered model of hao-obf's VM bytecode
/// format and keystream — kept independent of `hao-obf` (no Cargo dep).
pub(crate) mod isa;

mod lift;
mod local_types;
mod recognize;
mod tables;

/// C3: recovers the opcode-index→semantics map by analysing the interpreter's
/// dispatch `switch` and handler bodies (rather than assuming hao-obf's order).
pub(crate) mod model;

use self::isa::{Lcg, OperandCipher, TagPermutation, OPCODE_COUNT};
use self::lift::lift;
use self::recognize::{find_haovm, find_stubs, is_run_shape, sig_is_object};
use self::tables::{classify_elem, recover_tables, ElemKind};
use crate::engine::blocks::method_arg_types;
use crate::engine::deadcode;
use crate::prelude::*;
use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::il::{Const, SlotAccess};

/// Recovered contents of the `HaoVm` type's `.cctor`, everything the lifter needs
/// to turn the blob back into CIL.
struct VmTables {
    /// The bytecode blob as stored in `Code` — still LCG-encrypted.
    code: Vec<u8>,
    /// The LCG keystream (seed + recurrence) the `.cctor` decrypts `Code` with.
    lcg: Lcg,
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
    /// The per-build operand cipher, recovered from the interpreter's byte
    /// readers — operands are XOR-keyed in the blob and must be un-keyed on
    /// decode.
    cipher: OperandCipher,
}

/// Devirtualizes every method hao-obf's VM protection virtualized, restoring the
/// original CIL onto each stub. A no-op (returns 0) on a module with no VM
/// interpreter ([`present`]). The now-dead interpreter type is left for the
/// scaffolding cleanup (the [`VmDevirt`](crate::deobfuscators::generic::VmDevirt)
/// leaf drops it). A method that can't be decoded or lifted keeps its stub (see
/// [`devirtualize_reporting`]).
pub fn devirtualize(module: &mut Module) -> Result<usize> {
    Ok(devirtualize_reporting(module).lifted)
}

/// The [`ProgressEvent::Custom`] kind reported for a virtualized method that
/// was left as a stub.
pub const SKIPPED_METHOD_EVENT: &str = "vm-method-skipped";

/// What [`devirtualize_reporting`] did.
#[derive(Debug, Default)]
pub struct DevirtualizeReport {
    /// How many stubs got their original CIL back.
    pub lifted: usize,
    /// The stubs left in place, with why: their bytecode didn't decode or
    /// lift (malformed or of an unknown shape).
    pub skipped: Vec<(Entry<Method>, String)>,
}

/// [`devirtualize`], reporting each method it had to leave virtualized
/// instead of failing the whole run.
pub fn devirtualize_reporting(module: &mut Module) -> DevirtualizeReport {
    let mut report = DevirtualizeReport::default();
    let Some(haovm) = find_haovm(module) else {
        return report;
    };
    let Some(tables) = recover_tables(&haovm) else {
        return report;
    };
    // Soundness gate: only devirtualize a VM whose per-handler semantics we can
    // fully recover by analysing its dispatch (rather than assuming hao-obf's
    // opcode order). A single unrecognized handler leaves the whole VM
    // virtualized rather than risking a mis-lift.
    let Some(semantics) = model::recover_model(&haovm) else {
        return report;
    };
    if !semantics.is_complete() {
        return report;
    }

    let perm = TagPermutation::from_inverse_table(tables.opmap);
    let blob = tables.lcg.decrypt(&tables.code);

    for (id, method) in find_stubs(module, &haovm) {
        let Some(&start) = tables.entries.get(id as usize) else {
            continue;
        };
        let end = tables
            .entries
            .get(id as usize + 1)
            .copied()
            .unwrap_or(blob.len() as u32);
        let start = start.saturating_add(semantics.header_len);
        let lifted = blob
            .get(start as usize..end as usize)
            .ok_or_else(|| format!("method {id}: blob range {start}..{end} out of bounds"))
            .and_then(|slice| {
                model::decode_all(slice, &perm, &tables.cipher, &semantics)
                    .map_err(|e| format!("method {id}: decoding failed: {e}"))
            })
            .and_then(|decoded| {
                let arg_types = method_arg_types(&method.get());
                lift(&decoded, start, &tables, &arg_types).map_err(|e| format!("method {id}: {e}"))
            });
        match lifted {
            Ok(body) => {
                method.get_mut().body = Some(body);
                report.lifted += 1;
            }
            Err(why) => report.skipped.push((method, why)),
        }
    }
    report
}

/// Whether a VM interpreter — hao-obf's or any structurally-equivalent one — is
/// present in `module`. Used by [`VmDevirt`](crate::deobfuscators::generic::VmDevirt)
/// to detect a module worth devirtualizing without committing to a name.
pub fn present(module: &Module) -> bool {
    find_haovm(module).is_some()
}

/// Removes the VM interpreter type once [`devirtualize`] has lifted every stub, so
/// the dead interpreter is dropped even when it is `public` (the generic
/// reachability pass keeps visible types) and no protector cleanup runs. Returns
/// whether a type was removed.
///
/// Guarded by a reachability check: the interpreter is removed only if nothing
/// outside it still references it, so a partially-devirtualized module (a stub the
/// lifter couldn't recover) is left intact rather than dangling.
pub fn remove_interpreter(module: &mut Module) -> bool {
    let Some(haovm) = find_haovm(module) else {
        return false;
    };
    // The interpreter's own references vanish with it and its nested types.
    let removed = haovm.with_nested();
    let referenced = module.all_types().into_iter().any(|t| {
        if removed.contains(&t) {
            return false;
        }
        let mut refs = Vec::new();
        deadcode::collect_type_refs(module, &t, &mut refs);
        refs.into_iter().any(|r| removed.contains(&r))
    });
    if referenced {
        return false;
    }
    deadcode::retain_types(module, |t| *t != haovm) > 0
}

/// Whether `insn` is `stsfld`/`ldsfld`/etc. naming a field with this simple name.
fn field_named(insn: &Instruction, name: &str) -> bool {
    matches!(&insn.operand, Operand::Token(t) if t.name() == name)
}

/// Whether `insn` is `ldc.i4 value`.
fn is_i4(insn: &Instruction, value: i32) -> bool {
    insn.const_value() == Some(Const::I4(value))
}

/// The local an instruction loads (any `ldloc` form).
pub(crate) fn loaded_local(insn: &Instruction) -> Option<u16> {
    match insn.local_access() {
        Some((SlotAccess::Load, local)) => Some(local),
        _ => None,
    }
}

/// The local an instruction stores into (any `stloc` form).
pub(crate) fn stored_local(insn: &Instruction) -> Option<u16> {
    match insn.local_access() {
        Some((SlotAccess::Store, local)) => Some(local),
        _ => None,
    }
}

/// The argument an instruction loads (any `ldarg` form).
pub(crate) fn loaded_arg(insn: &Instruction) -> Option<u16> {
    match insn.arg_access() {
        Some((SlotAccess::Load, arg)) => Some(arg),
        _ => None,
    }
}
