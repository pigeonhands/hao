//! One instruction's built-in semantics, and the branch/compare helpers it uses.

use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::prelude::well_known::SystemType;

use super::{
    boxing, casts, constrained, delegates, faults, field_receiver, indirect, route, static_fields,
    Ctx, Limit, StaticStore, Step, VmReport,
};
use crate::emul::Emulator;
use crate::emul::{compare, Comparison, Fault};
use crate::value::Value;
use crate::vm_string::VmString;
use crate::{intrinsics, opcodes};

/// Executes one instruction's default semantics over the machine state (`emu`)
/// and the run context (`ctx`), returning the [`Step`] the driver takes next.
/// This is the single opcode-semantics core shared by the concrete driver
/// (`run`) and, later, the abstract emulator — a `Bail` is the "couldn't
/// evaluate; abandon the run" (`None`-is-a-bail) contract.
pub fn builtin_step(insn: &Instruction, emu: &mut Emulator, ctx: &mut Ctx) -> Step {
    match builtin_step_inner(insn, emu, ctx) {
        Some(step) => step,
        None => Step::Bail,
    }
}

pub(super) fn builtin_step_inner(
    insn: &Instruction,
    emu: &mut Emulator,
    ctx: &mut Ctx,
) -> Option<Step> {
    // A `?` or an explicit `return None` in any arm becomes `Step::Bail`
    // in `builtin_step`.
    let pc = ctx.pc;
    let generics = ctx.generics;
    let run = &mut ctx.run;
    let opts = run.opts;
    // In a generic frame, a type the instruction names in terms of the
    // frame's type parameters (`box !T`, `newarr !!0`) is the type they stand
    // for here.
    let resolved = if generics.is_empty() {
        None
    } else {
        run.caches.resolve_instruction(generics, insn)
    };
    let insn = resolved.as_ref().unwrap_or(insn);
    let traits = opcodes::StepTraits::of(insn.opcode);
    if traits.dereferences() {
        if let Some(exception) = faults::dereference_fault(insn, emu) {
            return Some(Step::Throw(exception));
        }
    }
    let next = match insn.opcode {
        // Reaching `ret` is a successful completion: return the value on the
        // stack (possibly `Unknown`, e.g. for a `void` method). A `Bail` is
        // reserved strictly for "couldn't interpret" — budget, an unsupported
        // op, an unknown branch — so a caller can tell that apart from "ran,
        // produced nothing foldable", and never trusts a half-run method.
        OpCode::Ret => return Some(Step::Return(emu.peek())),
        OpCode::Br | OpCode::Br_S => target(insn)?,
        // `throw null` throws a NullReferenceException.
        OpCode::Throw => {
            return Some(Step::Throw(match emu.pop() {
                Value::Null => intrinsics::exceptions::runtime(SystemType::NullReferenceException),
                exception => exception,
            }))
        }
        OpCode::Rethrow => return Some(Step::Rethrow),
        OpCode::Leave | OpCode::Leave_S => return Some(Step::Leave(target(insn)?)),
        OpCode::Endfinally => return Some(Step::EndFinally),
        OpCode::Endfilter => return Some(Step::EndFilter(emu.pop().as_bool()?)),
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
        OpCode::Beq | OpCode::Beq_S => branch_if(emu, insn, pc, Comparison::Eq, false)?,
        OpCode::Bne_Un | OpCode::Bne_Un_S => branch_if(emu, insn, pc, Comparison::Ne, true)?,
        OpCode::Bge | OpCode::Bge_S => branch_if(emu, insn, pc, Comparison::Ge, false)?,
        OpCode::Bge_Un | OpCode::Bge_Un_S => branch_if(emu, insn, pc, Comparison::Ge, true)?,
        OpCode::Bgt | OpCode::Bgt_S => branch_if(emu, insn, pc, Comparison::Gt, false)?,
        OpCode::Bgt_Un | OpCode::Bgt_Un_S => branch_if(emu, insn, pc, Comparison::Gt, true)?,
        OpCode::Ble | OpCode::Ble_S => branch_if(emu, insn, pc, Comparison::Le, false)?,
        OpCode::Ble_Un | OpCode::Ble_Un_S => branch_if(emu, insn, pc, Comparison::Le, true)?,
        OpCode::Blt | OpCode::Blt_S => branch_if(emu, insn, pc, Comparison::Lt, false)?,
        OpCode::Blt_Un | OpCode::Blt_Un_S => branch_if(emu, insn, pc, Comparison::Lt, true)?,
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
        // A type's handle is its `Type` (`Type.GetTypeFromHandle` hands it
        // back as it is). A method's or field's handle isn't a value: its
        // consumers (`InitializeArray`, `GetMethodFromHandle`) read the
        // member from this instruction.
        OpCode::Ldtoken => {
            let ty = match &insn.operand {
                Operand::Token(token) => token
                    .as_type()
                    .and_then(|ty| crate::RuntimeType::of_token(&ty)),
                _ => None,
            };
            emu.push(ty.map_or(Value::Unknown, Value::Type));
            pc + 1
        }
        // The address of a local, as a `LocalRef` pointer: lets `initobj`
        // zero-initialize a value-type local and lets value-type method/field
        // access reach the struct in place.
        OpCode::Ldloca | OpCode::Ldloca_S => {
            let (_, n) = insn.local_access()?;
            emu.push(Value::LocalRef(n as usize));
            pc + 1
        }
        // The address of an argument, as an `ArgRef` pointer.
        OpCode::Ldarga | OpCode::Ldarga_S => {
            let (_, n) = insn.arg_access()?;
            emu.push(Value::ArgRef(n as usize));
            pc + 1
        }
        // `initobj T` zero-initializes the pointed-to storage: a fresh object
        // for an in-module struct, the type's zero otherwise.
        OpCode::Initobj => {
            let pointer = emu.pop();
            let Operand::Token(token) = &insn.operand else {
                return None;
            };
            let zero = crate::value::type_default(&token.as_type()?);
            match pointer {
                Value::StaticRef(field) => run.statics.set_field(&field, zero),
                pointer => emu.store_through(&pointer, zero)?,
            }
            pc + 1
        }
        OpCode::Ldstr => {
            emu.push(match &insn.operand {
                Operand::String(text) => Value::Str(run.caches.literal(text)),
                Operand::RawString(units) => Value::Str(VmString::from_units(units.clone())),
                _ => Value::Unknown,
            });
            pc + 1
        }
        OpCode::Ldsfld => return static_fields::load(insn, emu, ctx),
        OpCode::Ldsflda => return static_fields::address(insn, emu, ctx),
        OpCode::Stsfld => return static_fields::store(insn, emu, ctx),
        // Instance-field read/write on a modeled object (or a value-type
        // array element accessed through its `ldelema` pointer).
        OpCode::Ldfld => {
            let field = run.caches.field_operand(insn, opts.host.external)?;
            let receiver = emu.pop();
            let obj = field_receiver(receiver, &field, emu)?;
            let value = obj.borrow().load(&field).value_copy();
            emu.push(value);
            pc + 1
        }
        OpCode::Stfld => {
            let field = run.caches.field_operand(insn, opts.host.external)?;
            let value = emu.pop().value_copy();
            let receiver = emu.pop();
            let obj = field_receiver(receiver, &field, emu)?;
            crate::provenance::write(&obj)?.store(&field, value);
            pc + 1
        }
        // `ldflda` — the address of a field, as a FieldRef pointer. Used to
        // access a value-type struct field in place or pass a field by ref.
        OpCode::Ldflda => {
            let field = run.caches.field_operand(insn, opts.host.external)?;
            let receiver = emu.pop();
            let obj = field_receiver(receiver, &field, emu)?;
            emu.push(Value::FieldRef(obj, field));
            pc + 1
        }
        OpCode::Box => {
            boxing::box_value(insn, emu)?;
            pc + 1
        }
        OpCode::Unbox => match boxing::unbox(insn, emu)? {
            boxing::Unboxed::Value => pc + 1,
            boxing::Unboxed::Throw(exception) => return Some(Step::Throw(exception)),
        },
        OpCode::Unbox_Any => match boxing::unbox_any(insn, emu)? {
            boxing::Unboxed::Value => pc + 1,
            boxing::Unboxed::Throw(exception) => return Some(Step::Throw(exception)),
        },
        OpCode::Castclass => return casts::cast_class(insn, emu, run.caches),
        OpCode::Isinst => return casts::is_instance(insn, emu, run.caches),
        OpCode::Sizeof => return casts::size_of(insn, emu),
        OpCode::Ldftn | OpCode::Ldvirtftn => {
            delegates::load_function(insn, emu)?;
            pc + 1
        }
        OpCode::Newobj => return route::dispatch_new(insn, emu, ctx),
        OpCode::Call | OpCode::Callvirt | OpCode::Calli => {
            return route::dispatch_call(insn, emu, ctx);
        }
        // The handle to a vararg method's extra arguments, for an `ArgIterator`.
        OpCode::Arglist => {
            let handle = intrinsics::arg_iterator::handle(emu.varargs());
            emu.push(handle);
            pc + 1
        }
        // TypedReference: make one, and take its pointer or type back out.
        OpCode::Mkrefany | OpCode::Refanyval | OpCode::Refanytype => {
            return indirect::typed_reference(insn, emu);
        }
        // Raw memory: allocate, copy and fill blocks of bytes.
        OpCode::Localloc | OpCode::Cpblk | OpCode::Initblk => {
            indirect::raw_memory(insn, emu, &opts.limits, run.report)?;
            pc + 1
        }
        // `constrained. T`, run with the `callvirt` it prefixes.
        OpCode::Constrained => return constrained::step(insn, emu, ctx),
        // A typed read or write through a pointer.
        OpCode::Ldobj | OpCode::Stobj | OpCode::Cpobj => {
            indirect::typed(insn, emu, run.statics)?;
            pc + 1
        }
        // Prefixes that change nothing in a single-threaded run. A breakpoint
        // is an instruction a debugger hook sees like any other.
        OpCode::Volatile
        | OpCode::Readonly
        | OpCode::Unaligned
        | OpCode::Tail
        | OpCode::No
        | OpCode::Break => pc + 1,
        // `ckfinite`: a NaN or infinity throws `ArithmeticException`.
        OpCode::Ckfinite => {
            if let Some(Value::F64(v, _)) = emu.stack.last() {
                if !v.is_finite() {
                    return Some(Step::Throw(intrinsics::exceptions::runtime(
                        SystemType::ArithmeticException,
                    )));
                }
            }
            pc + 1
        }
        OpCode::Jmp => return route::dispatch_jump(insn, emu, ctx),
        // Everything left goes to the emulator.
        _ => return emulated(insn, traits, emu, run.statics, run.report),
    };
    // Fall-through to the next instruction is the common case; distinguish it
    // from a real jump so the driver (and overrides) can treat it cheaply.
    Some(if next == pc + 1 {
        Step::Advance
    } else {
        Step::Jump(next)
    })
}

/// Evaluates a two-operand comparison branch and returns the next pc.
pub(super) fn branch_if(
    emu: &mut Emulator,
    insn: &Instruction,
    pc: usize,
    comparison: Comparison,
    unsigned: bool,
) -> Option<usize> {
    let b = emu.pop();
    let a = emu.pop();
    Some(if compare(&a, &b, comparison, unsigned)? {
        target(insn)?
    } else {
        pc + 1
    })
}

/// The absolute instruction index a single-target branch jumps to.
pub(super) fn target(insn: &Instruction) -> Option<usize> {
    match &insn.operand {
        Operand::Target(label) => Some(label.0),
        _ => None,
    }
}

/// A value, array or pointer operation: the emulator's to run. An opcode
/// it doesn't model stops the run, and an operation that faults on known
/// operands throws.
fn emulated(
    insn: &Instruction,
    traits: opcodes::StepTraits,
    emu: &mut Emulator,
    statics: &mut StaticStore,
    report: &mut VmReport,
) -> Option<Step> {
    // Everything left goes to the emulator, which models the value,
    // array and pointer ops. An opcode left over isn't modeled and stops
    // the run. An operation that faults on known operands throws
    // instead.
    if !traits.is_emulated() {
        report.not_modeled = Some(insn.opcode);
        return None;
    }
    // Through a pointer into bytes, at the access's width.
    if traits.accesses_bytes() {
        if let Some(done) = indirect::byte_access(insn, emu) {
            done?;
            return Some(Step::Advance);
        }
    }
    // Through a static field's address: the static store.
    if (traits.reads_through_pointer() || traits.writes_through_pointer())
        && static_fields::pointer_access(traits, insn.opcode, emu, statics)
    {
        return Some(Step::Advance);
    }
    // A write through a pointer we can't resolve would be dropped.
    if traits.writes_through_pointer()
        && !matches!(
            emu.stack.iter().rev().nth(1),
            Some(Value::ElemRef(..) | Value::LocalRef(_) | Value::ArgRef(_) | Value::FieldRef(..))
        )
    {
        return None;
    }
    if let Err(fault) = emu.try_emulate(insn) {
        let exception = match fault {
            Fault::DivideByZero => SystemType::DivideByZeroException,
            Fault::Overflow => SystemType::OverflowException,
            // No exception and no value: the run can't go on.
            Fault::Unspecified => return None,
        };
        return Some(Step::Throw(intrinsics::exceptions::runtime(exception)));
    }
    // A `newarr` past the array-length limit degrades to `Unknown` in
    // the emulator; surface it as a hard limit here so a huge-alloc
    // input is reported, not silently folded away.
    if emu.hit_array_cap {
        report.limit_hit = Some(Limit::ArrayLen);
        return None;
    }
    Some(Step::Advance)
}
