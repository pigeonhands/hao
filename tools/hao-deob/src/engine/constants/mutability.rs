//! Static-field mutability analysis: which statics may change after their
//! `.cctor`, and so must never be folded to a cctor-time value.

use std::collections::{HashMap, HashSet};

use hao::dotnet::entries::{Entry, Field, Method, TypeDef, TypeDefOrRef};
use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand, SlotAccess};
use hao::dotnet::md::streams::tables_stream::FieldFlags;
use hao::dotnet::signature::{PrimitiveType, TypeSig};
use hao::prelude::well_known::{
    ArrayMethod, BitConverterMethod, BufferMethod, EncodingMethod, WellKnownMethod,
};

use super::initialization::Initialization;
use crate::engine::access::field_externally_visible;
use crate::engine::interp::StaticStore;
use crate::prelude::*;

/// Static fields written outside their initialization, i.e. mutated at
/// runtime, so NOT safe to fold their `ldsfld` to a single cctor-time value.
/// An identity [`HashSet`] (`Entry` hashes/compares by pointer) so dedup and
/// later lookups are O(1).
///
/// A field is "written" if it is reassigned (`stsfld`) outside its
/// initialization ([`Initialization::writes_while_initializing`]: another
/// type's `.cctor` assigns it whenever that type is first used), *or* its
/// address is taken (`ldsflda`) outside its initializer: a stored address can
/// be written through (`stind`/`stobj`/`initobj` or passed by-ref), so such a
/// field is conservatively treated as mutable.
///
/// A type whose initialization makes such a write does more than assign its
/// own statics; it is added to `observable_initializations`.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
pub(super) fn runtime_written_statics(
    module: &Module,
    methods: &[Entry<Method>],
    initialization: &Initialization,
    observable_initializations: &mut HashSet<Entry<TypeDef>>,
) -> HashSet<Entry<Field>> {
    let mut written: HashSet<Entry<Field>> = HashSet::new();
    for method in methods {
        let md = method.get();
        let Some(body) = md.body.as_ref() else {
            continue;
        };
        for insn in &body.instructions {
            if !matches!(insn.opcode, OpCode::Stsfld | OpCode::Ldsflda) {
                continue;
            }
            let Some(field) = static_field(module, insn) else {
                continue;
            };
            let initializing = if insn.opcode == OpCode::Stsfld {
                initialization.writes_while_initializing(method, &field)
            } else {
                initialization.is_initializer_of(method, &field)
            };
            if !initializing {
                observable_initializations
                    .extend(initialization.initializations_writing_elsewhere(method, &field));
                written.insert(field);
            }
        }
    }
    written
}

/// Static fields holding an array or object that may be changed at runtime
/// (outside any `.cctor`): every reference a `ldsfld F` loads that is used for
/// anything but reading. Reading is loading an element, the length or a field,
/// passing the reference to a BCL method that only reads that argument
/// ([`call_only_reads`]), and copying it to a local that is itself only read.
/// An element store or address (`stelem`/`ldelema`), any other call it is
/// passed to, a field it is stored in, a `dup` that is then used so, or a
/// block boundary it crosses on the stack all let the storage be written; the
/// cctor-time contents of such a field are not invariant, so a `ldsfld arr;
/// idx; ldelem` read must not be folded to the cctor-time element, and a call
/// reading it must not be replaced by one evaluation's result.
///
/// Reassignment of the field itself (`stsfld`/`ldsflda`) is handled by
/// [`runtime_written_statics`]; this pass covers the orthogonal case where the
/// field is never reassigned but the storage it points at is written into.
/// What a field's own initializer does with it is its initialization.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
pub(super) fn runtime_mutated_reference_statics(
    module: &Module,
    methods: &[Entry<Method>],
    initialization: &Initialization,
    observable_initializations: &mut HashSet<Entry<TypeDef>>,
) -> HashSet<Entry<Field>> {
    let mut mutated: HashSet<Entry<Field>> = HashSet::new();
    let mut mutate = |method: &Entry<Method>, field: Entry<Field>| {
        if holds_mutable_storage(&field) {
            observable_initializations
                .extend(initialization.initializations_writing_elsewhere(method, &field));
            mutated.insert(field);
        }
    };
    for method in methods {
        let md = method.get();
        let loaded_static = |insn: &Instruction| {
            static_field(module, insn)
                .filter(|field| !initialization.is_initializer_of(method, field))
        };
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
            body.instructions
                .iter()
                .filter(|insn| insn.opcode == OpCode::Ldsfld)
                .filter_map(loaded_static)
                .for_each(|field| mutate(method, field));
            continue;
        };
        let copies = local_copies(module, body);
        for block in blocks.blocks() {
            // `stack[k] = Some(F)` means that evaluation-stack slot holds the
            // reference loaded by `ldsfld F`.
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
                let local_access = insn.local_access();
                let copy_of = |access: SlotAccess| match local_access {
                    Some((found, local)) if found == access => copies.get(&local),
                    _ => None,
                };
                for (position, slot) in popped.into_iter().enumerate() {
                    if let Some(field) = slot {
                        let reads_only = position == 0 && is_read_through_reference(insn.opcode)
                            || copy_of(SlotAccess::Store).is_some()
                            || call_only_reads(insn, position);
                        if !reads_only {
                            mutate(method, field);
                        }
                    }
                }
                for k in 0..push.max(0) as usize {
                    let slot = if k != 0 {
                        None
                    } else if insn.opcode == OpCode::Ldsfld {
                        loaded_static(insn)
                    } else {
                        copy_of(SlotAccess::Load).cloned()
                    };
                    stack.push(slot);
                }
            }
            // Left on the stack for a successor: what it does there is not
            // tracked.
            stack
                .into_iter()
                .flatten()
                .for_each(|field| mutate(method, field));
        }
    }
    mutated
}

/// Whether what `field` holds can be changed without assigning the field: an
/// array or an object. A scalar, a struct (copied when loaded), a string and
/// a delegate cannot.
pub(super) fn holds_mutable_storage(field: &Entry<Field>) -> bool {
    fn is_mutable(ty: &TypeSig) -> bool {
        match ty {
            TypeSig::Primitive(primitive) => *primitive == PrimitiveType::Object,
            TypeSig::ValueType(_) | TypeSig::Ptr(_) | TypeSig::FnPtr(_) => false,
            TypeSig::Class(TypeDefOrRef::TypeDef(class)) => !class.get().is_delegate(),
            TypeSig::Class(TypeDefOrRef::TypeRef(_) | TypeDefOrRef::TypeSpec(_))
            | TypeSig::SzArray(_)
            | TypeSig::Array { .. }
            | TypeSig::Var(_)
            | TypeSig::MVar(_) => true,
            TypeSig::GenericInst { generic, .. } => is_mutable(generic),
            TypeSig::ByRef(ty) | TypeSig::Pinned(ty) | TypeSig::Modified { ty, .. } => {
                is_mutable(ty)
            }
        }
    }
    is_mutable(&field.get().signature.ty)
}

/// The locals of `body` that only ever hold what one static field held: every
/// store to such a local directly follows an `ldsfld` of the same field, and
/// its address is never taken.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn local_copies(module: &Module, body: &MethodBody) -> HashMap<u16, Entry<Field>> {
    let mut copies: HashMap<u16, Option<Entry<Field>>> = HashMap::new();
    let mut previous: Option<&Instruction> = None;
    for insn in &body.instructions {
        if let Some((access, local)) = insn.local_access() {
            match access {
                SlotAccess::Store => {
                    let source = previous
                        .filter(|previous| previous.opcode == OpCode::Ldsfld)
                        .and_then(|previous| static_field(module, previous));
                    copies
                        .entry(local)
                        .and_modify(|held| {
                            if *held != source {
                                *held = None;
                            }
                        })
                        .or_insert(source);
                }
                SlotAccess::Address => {
                    copies.insert(local, None);
                }
                SlotAccess::Load => {}
            }
        }
        previous = Some(insn);
    }
    copies
        .into_iter()
        .filter_map(|(local, held)| Some((local, held?)))
        .collect()
}

/// Whether `op` reads through the reference on top of the stack without
/// letting it be written: an element, the length, or a field.
fn is_read_through_reference(op: OpCode) -> bool {
    is_element_read(op) || matches!(op, OpCode::Ldlen | OpCode::Ldfld)
}

/// Whether `insn` calls a BCL method that only reads the argument at
/// `position` (the receiver is position 0 of an instance method).
fn call_only_reads(insn: &Instruction, position: usize) -> bool {
    if !matches!(insn.opcode, OpCode::Call | OpCode::Callvirt) {
        return false;
    }
    let Operand::Token(callee) = &insn.operand else {
        return false;
    };
    match callee.well_known_method() {
        Some(WellKnownMethod::Encoding(
            EncodingMethod::GetString | EncodingMethod::GetStringPart,
        )) => position == 1,
        Some(WellKnownMethod::BitConverter(
            BitConverterMethod::ToInt16
            | BitConverterMethod::ToUInt16
            | BitConverterMethod::ToInt32
            | BitConverterMethod::ToUInt32
            | BitConverterMethod::ToInt64
            | BitConverterMethod::ToUInt64
            | BitConverterMethod::ToSingle
            | BitConverterMethod::ToDouble
            | BitConverterMethod::ToChar,
        )) => position == 0,
        // The source array of a copy.
        Some(
            WellKnownMethod::Buffer(
                BufferMethod::BlockCopy | BufferMethod::ByteLength | BufferMethod::GetByte,
            )
            | WellKnownMethod::Array(
                ArrayMethod::Copy | ArrayMethod::CopyRange | ArrayMethod::GetLength,
            ),
        ) => position == 0,
        _ => false,
    }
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

/// Adds to `mutated` every static sharing storage with one already in it:
/// when two statics hold (or reach, through an element or a field) the same
/// array or object, a write through either is seen through both. `statics` is
/// the store the initializers filled.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
pub(super) fn spread_to_shared_storage(mutated: &mut HashSet<Entry<Field>>, statics: &StaticStore) {
    let mut holders: HashMap<usize, Vec<Entry<Field>>> = HashMap::new();
    for (field, _, value) in statics.iter() {
        let mut storage = HashSet::new();
        collect_storage(value, &mut storage);
        for identity in storage {
            holders.entry(identity).or_default().push(field.clone());
        }
    }
    loop {
        let before = mutated.len();
        for sharing in holders.values().filter(|sharing| sharing.len() > 1) {
            if sharing.iter().any(|field| mutated.contains(field)) {
                mutated.extend(sharing.iter().cloned());
            }
        }
        if mutated.len() == before {
            break;
        }
    }
}

/// The identities of the arrays and objects `value` is or reaches.
fn collect_storage(value: &Value, storage: &mut HashSet<usize>) {
    match value {
        Value::Array(array) | Value::ElemRef(array, _) | Value::BytePtr(array, _) => {
            if storage.insert(std::rc::Rc::as_ptr(array) as usize) {
                for item in &array.borrow().items {
                    collect_storage(item, storage);
                }
            }
        }
        Value::Object(object) | Value::FieldRef(object, _) => {
            if storage.insert(std::rc::Rc::as_ptr(object) as usize) {
                for (_, held) in object.borrow().fields() {
                    collect_storage(held, storage);
                }
            }
        }
        Value::Unknown
        | Value::Null
        | Value::I32(_)
        | Value::I64(_)
        | Value::F64(..)
        | Value::Str(_)
        | Value::Encoding(_)
        | Value::Native(_)
        | Value::LocalRef(_)
        | Value::ArgRef(_)
        | Value::BoxRef(_)
        | Value::TypedRef(_)
        | Value::StaticRef(_)
        | Value::Boxed(_)
        | Value::Bcl(_)
        | Value::Type(_) => {}
    }
}
