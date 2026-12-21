//! Folding reads of invariant statics — readonly scalars and constant-pool
//! array elements — to the literals the populated static store holds.

use std::collections::HashSet;

use hao::dotnet::entries::{Entry, Field, Method};
use hao::dotnet::il::{Const, Instruction, MethodBody, OpCode};

use super::mutability::static_field;
use crate::engine::blocks::Blocks;
use crate::engine::interp::{self, Host, ResourceProvider, StaticStore, VmOptions};
use crate::engine::module_host::ModuleIntrinsics;
use crate::prelude::*;
use hao_vm::Purity;

/// Folds `ldsfld F` to the literal `F` holds, for a static *scalar* field that is
/// only written by a `.cctor` (so its value is invariant) and whose `.cctor`-time
/// value is a known `i32` in `statics`. This reverses field-keyed opaque
/// predicates: the guard's `ldsfld` becomes a constant, which the control-flow
/// pass then resolves. Per-block, so branch targets stay valid.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
pub(super) fn fold_readonly_static_scalars(
    methods: &[Entry<Method>],
    statics: &mut StaticStore,
    resources: &dyn ResourceProvider,
    written: &HashSet<Entry<Field>>,
) -> usize {
    let mut folded = 0usize;
    for method in methods {
        method.edit_body(|body| {
            let Ok(mut blocks) = Blocks::from_body(body) else {
                return;
            };
            let mut changed = false;
            for id in blocks.block_ids() {
                let block = blocks.block_mut(id);
                for insn in &mut block.instructions {
                    if insn.opcode != OpCode::Ldsfld {
                        continue;
                    }
                    let field = match &insn.operand {
                        Operand::Token(MemberToken::Field(f)) => f.clone(),
                        _ => continue,
                    };
                    if written.contains(&field) {
                        continue; // mutated at runtime — not a constant
                    }
                    let synthetic = MethodBody {
                        instructions: vec![insn.clone(), Instruction::ret()],
                        ..Default::default()
                    };
                    let opts = VmOptions {
                        host: Host {
                            intrinsics: &ModuleIntrinsics::new(resources),
                            ..Host::default()
                        },
                        purity: Purity::Strict,
                        init_types: true,
                        ..VmOptions::default()
                    };
                    if let Some(Value::I32(v)) =
                        interp::eval_with_statics_options(&synthetic, &[], statics, opts)
                    {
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
/// `statics`. The three instructions are evaluated as a tiny read-only body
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
    statics: &mut StaticStore,
    resources: &dyn ResourceProvider,
    written: &HashSet<Entry<Field>>,
    array_mutated: &HashSet<Entry<Field>>,
) -> usize {
    let mut folded = 0usize;
    for method in methods {
        method.edit_body(|body| {
            let Ok(mut blocks) = Blocks::from_body(body) else {
                return;
            };
            let mut changed = false;
            for id in blocks.block_ids() {
                let block = blocks.block_mut(id);
                let code = &mut block.instructions;
                let mut i = 0;
                while i + 2 < code.len() {
                    if code[i].opcode == OpCode::Ldsfld
                        && matches!(code[i + 1].const_value(), Some(Const::I4(_)))
                        && is_int_ldelem(code[i + 2].opcode)
                        && static_field(module, &code[i])
                            .is_none_or(|f| !written.contains(&f) && !array_mutated.contains(&f))
                    {
                        let synthetic = MethodBody {
                            instructions: vec![
                                code[i].clone(),
                                code[i + 1].clone(),
                                code[i + 2].clone(),
                                Instruction::ret(),
                            ],
                            ..Default::default()
                        };
                        let opts = VmOptions {
                            host: Host {
                                intrinsics: &ModuleIntrinsics::new(resources),
                                ..Host::default()
                            },
                            purity: Purity::Strict,
                            init_types: true,
                            ..VmOptions::default()
                        };
                        if let Some(Value::I32(v)) =
                            interp::eval_with_statics_options(&synthetic, &[], statics, opts)
                        {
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
