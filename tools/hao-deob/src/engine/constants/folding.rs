//! Folding reads of invariant statics — readonly scalars and constant-pool
//! array elements — to the literals the populated static store holds.

use std::collections::{HashMap, HashSet};

use hao::dotnet::entries::{Entry, Field, Method};
use hao::dotnet::il::{Const, Instruction, MethodBody, OpCode};

use super::initialization::Initialization;
use super::mutability::static_field;
use crate::engine::blocks::Blocks;
use crate::engine::interp::{self, Host, ResourceProvider, RunCache, StaticStore, VmOptions};
use crate::engine::module_host::ModuleIntrinsics;
use crate::prelude::*;
use hao_vm::Purity;

/// Folds `ldsfld F` to the literal `F` holds, for a static *scalar* field that is
/// only written by a `.cctor` (so its value is invariant) and whose `.cctor`-time
/// value is a known `i32` in `store`. This reverses field-keyed opaque
/// predicates: the guard's `ldsfld` becomes a constant, which the control-flow
/// pass then resolves. Per-block, so branch targets stay valid.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
pub(super) fn fold_readonly_static_scalars(
    methods: &[Entry<Method>],
    store: &mut Store<'_>,
    written: &HashSet<Entry<Field>>,
    initialization: &Initialization,
) -> usize {
    let mut folded = 0usize;
    // Each field is read from the store once.
    let mut values: HashMap<Entry<Field>, Option<i32>> = HashMap::new();
    for method in methods {
        // A field written at runtime isn't a constant, nor is one whose
        // initialization this method may run during.
        let is_constant = |field: &Entry<Field>| {
            !written.contains(field) && !initialization.may_read_early(method, field)
        };
        method.edit_body(|body| {
            if !body
                .instructions
                .iter()
                .any(|insn| loaded_static(insn).is_some_and(is_constant))
            {
                return;
            }
            let Ok(mut blocks) = Blocks::from_body(body) else {
                return;
            };
            let mut changed = false;
            for id in blocks.block_ids() {
                let block = blocks.block_mut(id);
                for insn in &mut block.instructions {
                    if !loaded_static(insn).is_some_and(is_constant) {
                        continue;
                    }
                    let Some(field) = loaded_static(insn).cloned() else {
                        continue;
                    };
                    let value = *values
                        .entry(field)
                        .or_insert_with(|| evaluate_to_i32(vec![insn.clone()], store));
                    if let Some(v) = value {
                        *insn = Instruction::ldc_i4(v);
                        changed = true;
                        folded += 1;
                    }
                }
            }
            if changed {
                *body = blocks.to_body();
            }
        });
    }
    folded
}

/// Folds integer constant-pool reads — `ldsfld <static array>; ldc idx;
/// ldelem.*` — back to the literal they load, using the `.cctor`-populated
/// `store`. The three instructions are evaluated as a tiny read-only body
/// (the interpreter already models `ldsfld` against the store and `ldelem`), and
/// only folded when the result is a known `i32`. Per-block, so branch targets
/// stay valid. A field that is reassigned (`written`) or whose elements are
/// mutated at runtime (`array_mutated`) is skipped — its cctor-time contents are
/// not invariant, so folding would substitute a stale element. Returns how many
/// reads were folded.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
pub(super) fn fold_static_array_reads(
    module: &Module,
    methods: &[Entry<Method>],
    store: &mut Store<'_>,
    written: &HashSet<Entry<Field>>,
    array_mutated: &HashSet<Entry<Field>>,
    initialization: &Initialization,
) -> usize {
    let mut folded = 0usize;
    // Each element is read from the store once.
    let mut elements: HashMap<ElementRead, Option<i32>> = HashMap::new();
    for method in methods {
        let is_constant = |field: &Entry<Field>| {
            !written.contains(field)
                && !array_mutated.contains(field)
                && !initialization.may_read_early(method, field)
        };
        method.edit_body(|body| {
            // A read lies within one block, so in consecutive instructions.
            if !body.instructions.windows(3).any(is_constant_index_read) {
                return;
            }
            let Ok(mut blocks) = Blocks::from_body(body) else {
                return;
            };
            let mut changed = false;
            for id in blocks.block_ids() {
                let block = blocks.block_mut(id);
                let code = &mut block.instructions;
                let mut i = 0;
                while i + 2 < code.len() {
                    if is_constant_index_read(&code[i..i + 3])
                        && static_field(module, &code[i]).is_some_and(|f| is_constant(&f))
                    {
                        let read = ElementRead::of(module, &code[i..i + 3]);
                        let value = match read {
                            Some(read) => *elements
                                .entry(read)
                                .or_insert_with(|| evaluate_to_i32(code[i..i + 3].to_vec(), store)),
                            None => None,
                        };
                        if let Some(v) = value {
                            code.splice(i..=i + 2, [Instruction::ldc_i4(v)]);
                            changed = true;
                            folded += 1;
                            continue;
                        }
                    }
                    i += 1;
                }
            }
            if changed {
                *body = blocks.to_body();
            }
        });
    }
    folded
}

/// One `ldsfld <array>; ldc.i4 <index>; ldelem.<int>` read: what its value
/// depends on.
#[derive(PartialEq, Eq, Hash)]
struct ElementRead {
    array: Entry<Field>,
    index: i32,
    /// The `ldelem` variant, which decides how the element is widened.
    read: OpCode,
}

impl ElementRead {
    fn of(module: &Module, code: &[Instruction]) -> Option<Self> {
        let [array, index, read] = code else {
            return None;
        };
        let Some(Const::I4(index)) = index.const_value() else {
            return None;
        };
        Some(Self {
            array: static_field(module, array)?,
            index,
            read: read.opcode,
        })
    }
}

/// The populated static store, with what a run against it needs.
pub(super) struct Store<'a> {
    pub(super) statics: &'a mut StaticStore,
    pub(super) run_cache: &'a mut RunCache,
    pub(super) resources: &'a dyn ResourceProvider,
}

/// Runs `instructions` followed by `ret` against `store`, for the `i32` it
/// leaves.
fn evaluate_to_i32(mut instructions: Vec<Instruction>, store: &mut Store<'_>) -> Option<i32> {
    let Store {
        statics,
        run_cache,
        resources,
    } = store;
    instructions.push(Instruction::ret());
    let body = MethodBody {
        instructions,
        ..Default::default()
    };
    let opts = VmOptions {
        host: Host {
            intrinsics: &ModuleIntrinsics::new(*resources),
            ..Host::default()
        },
        purity: Purity::Strict,
        init_types: true,
        ..VmOptions::default()
    };
    match interp::Run::body(&body)
        .statics(statics)
        .caches(run_cache)
        .options(opts)
        .value()
    {
        Some(Value::I32(value)) => Some(value),
        _ => None,
    }
}

/// The in-module static field `insn` loads, if it is an `ldsfld` of one.
fn loaded_static(insn: &Instruction) -> Option<&Entry<Field>> {
    match (insn.opcode, &insn.operand) {
        (OpCode::Ldsfld, Operand::Token(MemberToken::Field(field))) => Some(field),
        _ => None,
    }
}

/// Whether `code` is `ldsfld <array>; ldc.i4 <index>; ldelem.<int>`.
fn is_constant_index_read(code: &[Instruction]) -> bool {
    matches!(code, [array, index, read]
        if array.opcode == OpCode::Ldsfld
            && matches!(index.const_value(), Some(Const::I4(_)))
            && is_int_ldelem(read.opcode))
}

/// Whether `op` is an `ldelem` that pushes an `i32` (so its result can fold to
/// `ldc.i4`).
fn is_int_ldelem(op: OpCode) -> bool {
    matches!(
        op,
        OpCode::Ldelem_I4
            | OpCode::Ldelem_U4
            | OpCode::Ldelem_I1
            | OpCode::Ldelem_U1
            | OpCode::Ldelem_I2
            | OpCode::Ldelem_U2
    )
}
