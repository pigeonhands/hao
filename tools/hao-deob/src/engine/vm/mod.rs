//! Devirtualizer for stack-VM protections: methods compiled to a bytecode
//! blob that an interpreter type emitted into the module runs.
//!
//! A virtualized method's body is a thin stub that calls the interpreter's
//! dispatch method with a method id and its arguments. This pass recovers the
//! original CIL statically, without running the interpreter, from what the
//! interpreter itself shows. Nothing is keyed on a name: every type, method
//! and field is found by its shape.
//!
//! 1. `find_interpreter` recognises the interpreter: a type with a `.cctor`, a
//!    `(int32, object[]) -> object` dispatch method, and static array fields
//!    that `recover_tables` reads out of the `.cctor`: the encrypted blob, its
//!    keystream (seed and recurrence), the opcode map (the per-build tag
//!    permutation), the method entry offsets and the method, field and string
//!    operand tables. Two fields that could hold the same table recover
//!    nothing.
//! 2. `recover_model` recovers what each opcode *means* from the handlers of
//!    the dispatch `switch`, and the length of the frame header in front of
//!    each method's bytecode. The switch also gives the number of opcodes.
//! 3. `find_stubs` finds the methods whose whole body is the stub shape. Each
//!    one's bytecode is decrypted, decoded with `decode_all` and turned back
//!    into CIL by `lift`, which is installed only if its evaluation stack is
//!    consistent.
//!
//! The interpreter type is then unreferenced and [`remove_interpreter_type`]
//! drops it.
//!
//! **Coverage.** `lift_one` has an arm for every `VmInstr` the model decodes:
//! the integer core in 32 and 64 bits (`ldc.i4`/`ldc.i8`, `conv.*`, arithmetic,
//! bitwise, compare and branch opcodes), floating point (`ldc.r4`/`ldc.r8`,
//! `conv.r4`/`conv.r8`/`conv.r.un`), method calls, `ldstr`, and field access,
//! instance and static. The VM is type-erased (one `Add` serves every width),
//! so `infer_local_types` abstractly interprets the lifted stream to give each
//! local its CIL type: `int32`/`int64`/`float32`/`float64` for numbers (a slot
//! widens only when a wider value is provably stored into it), and for
//! references the type stored into it, `object` when paths disagree.
//!
//! **Not handled:** arrays (`newarr`/`ldelem`/`stelem`/`ldlen`), `ldflda`,
//! `box`/`unbox`, and exception regions. A method that can't be decoded or
//! lifted keeps its stub, and if any dispatch handler fails to classify
//! (`recover_model` reports a `Semantic::Unknown`) the whole VM is left
//! virtualized: the devirtualizer never acts on an instruction set it hasn't
//! fully recovered.

/// The bytecode format: framing, keystream and operand cipher.
pub(crate) mod isa;

mod lift;
mod local_types;
mod recognize;
mod tables;

/// The opcode-index→semantics map, recovered from the interpreter's dispatch
/// `switch` and handler bodies.
pub(crate) mod model;

use self::isa::{Lcg, OperandCipher, TagPermutation};
use self::lift::lift;
use self::recognize::{find_interpreter, find_stubs, is_run_shape, sig_is_object, Interpreter};
use self::tables::{classify_elem, recover_tables, ElemKind};
use crate::engine::blocks::method_arg_types;
use crate::prelude::*;
use hao::dotnet::entries::{Entry, Method, TypeDef};
use hao::dotnet::il::{Const, SlotAccess};
use hao::dotnet::signature::TypeSig;

/// Recovered contents of the interpreter type's `.cctor`: everything the lifter
/// needs to turn the blob back into CIL.
struct VmTables {
    /// The bytecode blob as stored in `Code` — still LCG-encrypted.
    code: Vec<u8>,
    /// The LCG keystream (seed + recurrence) the `.cctor` decrypts `Code` with.
    lcg: Lcg,
    /// `opcode_map[tag] = canonical opcode`: the per-build tag permutation's
    /// inverse, one entry per case of the dispatch `switch`.
    opcode_map: Vec<u8>,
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

/// Devirtualizes every method a VM protection virtualized, restoring the
/// original CIL onto each stub. A no-op (returns 0) on a module with no VM
/// interpreter ([`present`]). The dead interpreter type is left in place
/// ([`remove_interpreter`] drops it). A method that can't be decoded or lifted
/// keeps its stub (see [`devirtualize_reporting`]).
pub fn devirtualize(module: &mut Module) -> Result<usize> {
    Ok(devirtualize_reporting(module).lifted)
}

/// The [`ProgressEvent::Custom`] kind reported for a virtualized method that
/// was left as a stub.
pub const SKIPPED_METHOD_EVENT: &str = "vm-method-skipped";

/// What [`devirtualize_reporting`] did.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct DevirtualizeReport {
    /// The interpreter type that was recognised, if one was.
    pub interpreter: Option<Entry<TypeDef>>,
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
    let Some(Interpreter {
        ty: interpreter,
        tables,
    }) = find_interpreter(module)
    else {
        return report;
    };
    report.interpreter = Some(interpreter.clone());
    // Soundness gate: only devirtualize a VM whose per-handler semantics are
    // fully recovered from its dispatch. A single unrecognized handler leaves
    // the whole VM virtualized rather than risking a mis-lift.
    let Some(semantics) = model::recover_model(&interpreter) else {
        return report;
    };
    // The opcode map sends each tag to a case of the dispatch `switch`, so
    // the switch gives its size.
    if !semantics.is_complete() || tables.opcode_map.len() != semantics.semantics.len() {
        return report;
    }

    let perm = TagPermutation::from_inverse_table(tables.opcode_map.clone());
    let blob = tables.lcg.decrypt(&tables.code);

    for (id, method) in find_stubs(module, &interpreter) {
        let lifted = lift_method(id, &method, &blob, &tables, &perm, &semantics);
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

/// Decodes and lifts virtualized method `id`, whose stub is `method`. The
/// lifted body must leave the evaluation stack consistent on every path: a
/// body that doesn't is not what the stub ran.
fn lift_method(
    id: i32,
    method: &Entry<Method>,
    blob: &[u8],
    tables: &VmTables,
    perm: &TagPermutation,
    semantics: &model::RecoveredModel,
) -> std::result::Result<MethodBody, String> {
    let index = usize::try_from(id).map_err(|_| format!("method {id}: negative id"))?;
    let start = *tables
        .entries
        .get(index)
        .ok_or_else(|| format!("method {id}: no entry offset"))?;
    let end = tables
        .entries
        .get(index + 1)
        .copied()
        .unwrap_or(blob.len() as u32);
    let start = start.saturating_add(semantics.header_len);
    let slice = blob
        .get(start as usize..end as usize)
        .ok_or_else(|| format!("method {id}: blob range {start}..{end} out of bounds"))?;
    let decoded = model::decode_all(slice, perm, &tables.cipher, semantics)
        .map_err(|e| format!("method {id}: decoding failed: {e}"))?;
    let (arg_types, returns_value) = {
        let method = method.get();
        (
            method_arg_types(&method),
            method.signature.ret != TypeSig::VOID,
        )
    };
    let body =
        lift(&decoded, start, tables, &arg_types).map_err(|e| format!("method {id}: {e}"))?;
    body.stack_heights(returns_value)
        .map_err(|e| format!("method {id}: lifted code has an inconsistent stack: {e}"))?;
    Ok(body)
}

/// Whether a VM interpreter is present in `module`, recognised by structure
/// alone.
pub fn present(module: &Module) -> bool {
    find_interpreter(module).is_some()
}

/// Removes the VM interpreter type once [`devirtualize`] has lifted every
/// stub, even when it is `public` (dead-type removal keeps visible types).
/// Returns whether a type was removed; see [`remove_interpreter_type`].
pub fn remove_interpreter(module: &mut Module) -> bool {
    find_interpreter(module).is_some_and(|found| remove_interpreter_type(module, &found.ty))
}

/// Removes `interpreter`, a type [`devirtualize_reporting`] recognised, if
/// nothing outside it and its nested types still references it: a module with
/// a stub the lifter couldn't recover keeps its interpreter. Returns whether
/// the type was removed.
pub fn remove_interpreter_type(module: &mut Module, interpreter: &Entry<TypeDef>) -> bool {
    // The interpreter's own references vanish with it and its nested types.
    let removed = interpreter.with_nested();
    let referenced = module.all_types().into_iter().any(|t| {
        if removed.contains(&t) {
            return false;
        }
        module
            .referenced_types(&t)
            .into_iter()
            .any(|r| removed.contains(&r))
    });
    if referenced {
        return false;
    }
    module.retain_types(|t| t != interpreter) > 0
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
