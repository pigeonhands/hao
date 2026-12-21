//! Static-field mutability analysis: which statics may change after their
//! `.cctor`, and so must never be folded to a cctor-time value.

use std::collections::HashSet;

use hao::dotnet::entries::{Entry, Field, Method, TypeDef};
use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::dotnet::md::streams::tables_stream::FieldFlags;

use crate::engine::access::field_externally_visible;
use crate::prelude::*;

/// Static fields written outside any `.cctor` — i.e. mutated at runtime, so NOT
/// safe to fold their `ldsfld` to a single cctor-time value. An identity
/// [`HashSet`] (`Entry` hashes/compares by pointer) so dedup and later lookups
/// are O(1).
///
/// A field is "written" if it is reassigned (`stsfld`) *or* its address is taken
/// (`ldsflda`): a stored address can be written through (`stind`/`stobj`/`initobj`
/// or passed by-ref), so a field that is `ldsflda`'d at runtime is conservatively
/// treated as mutable — otherwise a mutable field would be folded as readonly.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
pub(super) fn runtime_written_statics(
    module: &Module,
    methods: &[Entry<Method>],
) -> HashSet<Entry<Field>> {
    let mut written: HashSet<Entry<Field>> = HashSet::new();
    for method in methods {
        let md = method.get();
        if md.is_cctor() {
            continue;
        }
        if let Some(body) = md.body.as_ref() {
            for insn in &body.instructions {
                if matches!(insn.opcode, OpCode::Stsfld | OpCode::Ldsflda) {
                    if let Operand::Token(token) = &insn.operand {
                        if let Some(f) = token.resolve_field(module) {
                            written.insert(f);
                        }
                    }
                }
            }
        }
    }
    written
}

/// Static *array* fields whose elements may be changed at runtime (outside any
/// `.cctor`): every array a `ldsfld F` loads whose reference is used for
/// anything but reading an element (`ldelem*`) or the length (`ldlen`). An
/// element store or address (`stelem`/`ldelema`), a call it is passed to, a
/// local or field it is stored in, a `dup` that is then used so, or a block
/// boundary it crosses on the stack all let the array be written; the
/// cctor-time contents of such a field are not invariant, so a `ldsfld arr;
/// idx; ldelem` read must not be folded to the cctor-time element.
///
/// Reassignment of the field itself (`stsfld`/`ldsflda`) is handled by
/// [`runtime_written_statics`]; this pass covers the orthogonal case where the
/// field is never reassigned but the array object it points at is written into.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
pub(super) fn runtime_mutated_array_statics(
    module: &Module,
    methods: &[Entry<Method>],
) -> HashSet<Entry<Field>> {
    let mut mutated: HashSet<Entry<Field>> = HashSet::new();
    for method in methods {
        let md = method.get();
        if md.is_cctor() {
            continue;
        }
        let Some(body) = md.body.as_ref() else {
            continue;
        };
        if !body
            .instructions
            .iter()
            .any(|insn| insn.opcode == OpCode::Ldsfld)
        {
            continue;
        }
        let Ok(blocks) = Blocks::from_body(body) else {
            // A body the block graph can't represent: every array it loads
            // may be written.
            mutated.extend(
                body.instructions
                    .iter()
                    .filter(|insn| insn.opcode == OpCode::Ldsfld)
                    .filter_map(|insn| static_field(module, insn)),
            );
            continue;
        };
        for block in blocks.blocks() {
            // `stack[k] = Some(F)` means that evaluation-stack slot holds the
            // array reference loaded by `ldsfld F`.
            let mut stack: Vec<Option<Entry<Field>>> = Vec::new();
            for insn in &block.instructions {
                if insn.opcode == OpCode::Dup {
                    let top = stack.last().cloned().flatten();
                    stack.push(top);
                    continue;
                }
                let (pop, push) = insn.stack_delta(false);
                let pop = pop.max(0) as usize;
                let popped = stack.split_off(stack.len().saturating_sub(pop));
                // Only an element read or `ldlen` may consume the array without
                // letting it be written.
                let reads_only = is_element_read(insn.opcode) || insn.opcode == OpCode::Ldlen;
                for (k, slot) in popped.into_iter().enumerate() {
                    if let Some(field) = slot {
                        if !(reads_only && k == 0) {
                            mutated.insert(field);
                        }
                    }
                }
                for k in 0..push.max(0) as usize {
                    let slot = if k == 0 && insn.opcode == OpCode::Ldsfld {
                        static_field(module, insn)
                    } else {
                        None
                    };
                    stack.push(slot);
                }
            }
            // Left on the stack for a successor: what it does there is not
            // tracked.
            mutated.extend(stack.into_iter().flatten());
        }
    }
    mutated
}

/// Whether `op` loads an array element by value.
fn is_element_read(op: OpCode) -> bool {
    matches!(
        op,
        OpCode::Ldelem
            | OpCode::Ldelem_I
            | OpCode::Ldelem_I1
            | OpCode::Ldelem_I2
            | OpCode::Ldelem_I4
            | OpCode::Ldelem_I8
            | OpCode::Ldelem_U1
            | OpCode::Ldelem_U2
            | OpCode::Ldelem_U4
            | OpCode::Ldelem_R4
            | OpCode::Ldelem_R8
            | OpCode::Ldelem_Ref
    )
}

/// The module's static fields another assembly can reach (see
/// [`field_externally_visible`]).
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
pub(super) fn externally_visible_statics(
    module: &Module,
    protector_type: fn(&TypeDef) -> bool,
) -> HashSet<Entry<Field>> {
    module
        .all_types()
        .iter()
        .filter(|t| !protector_type(&t.get()))
        .flat_map(|t| t.get().fields.clone())
        .filter(|f| f.get().flags.contains(FieldFlags::Static) && field_externally_visible(f))
        .collect()
}

/// The static field an `ldsfld`/`ldsflda` loads, if its operand resolves to one.
pub(super) fn static_field(module: &Module, insn: &Instruction) -> Option<Entry<Field>> {
    match &insn.operand {
        Operand::Token(token) => token.resolve_field(module),
        _ => None,
    }
}
