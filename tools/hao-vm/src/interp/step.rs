//! One instruction's built-in semantics, and the branch/compare helpers it uses.

use super::*;
use crate::emul::Fault;
use crate::vm_string::VmString;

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
    // Re-bind the context under the names the arms use, so each arm reads like
    // the original interpreter loop. A `?` or an explicit `return None` in any
    // arm becomes `Step::Bail` via `builtin_step`'s `unwrap_or`.
    let opts = ctx.opts;
    let depth = ctx.depth;
    let pc = ctx.pc;
    let code = ctx.code;
    let statics = &mut *ctx.statics;
    let report = &mut *ctx.report;
    let pending = &mut *ctx.pending;
    let generics = ctx.generics;
    let caches = &mut *ctx.caches;
    // In a generic frame, a type the instruction names in terms of the
    // frame's type parameters (`box !T`, `newarr !!0`) is the type they stand
    // for here.
    let resolved = if generics.is_empty() {
        None
    } else {
        caches.resolve_instruction(generics, insn)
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
        OpCode::Beq | OpCode::Beq_S => branch_if(emu, insn, pc, Cmp::Eq, false)?,
        OpCode::Bne_Un | OpCode::Bne_Un_S => branch_if(emu, insn, pc, Cmp::Ne, true)?,
        OpCode::Bge | OpCode::Bge_S => branch_if(emu, insn, pc, Cmp::Ge, false)?,
        OpCode::Bge_Un | OpCode::Bge_Un_S => branch_if(emu, insn, pc, Cmp::Ge, true)?,
        OpCode::Bgt | OpCode::Bgt_S => branch_if(emu, insn, pc, Cmp::Gt, false)?,
        OpCode::Bgt_Un | OpCode::Bgt_Un_S => branch_if(emu, insn, pc, Cmp::Gt, true)?,
        OpCode::Ble | OpCode::Ble_S => branch_if(emu, insn, pc, Cmp::Le, false)?,
        OpCode::Ble_Un | OpCode::Ble_Un_S => branch_if(emu, insn, pc, Cmp::Le, true)?,
        OpCode::Blt | OpCode::Blt_S => branch_if(emu, insn, pc, Cmp::Lt, false)?,
        OpCode::Blt_Un | OpCode::Blt_Un_S => branch_if(emu, insn, pc, Cmp::Lt, true)?,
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
                Value::StaticRef(field) => statics.set_field(&field, zero),
                pointer => emu.store_through(&pointer, zero)?,
            }
            pc + 1
        }
        OpCode::Ldstr => {
            emu.push(match &insn.operand {
                Operand::String(text) => Value::Str(caches.literal(text)),
                Operand::RawString(units) => Value::Str(VmString::from_units(units.clone())),
                _ => Value::Unknown,
            });
            pc + 1
        }
        OpCode::Ldsfld => {
            let Some(field) = static_field_operand(insn, generics, caches, opts.host.external)
            else {
                // A static of another assembly: the intrinsics answer for a
                // catalog field; any other reads as unknown.
                let Operand::Token(token) = &insn.operand else {
                    return None;
                };
                if !intrinsics::is_external_field(token) {
                    return None;
                }
                let value = match token.well_known_field() {
                    Some(field) => match opts.host.intrinsics.static_field(field) {
                        Intrinsic::Value(value) => value,
                        // A field read makes no callback to throw from.
                        Intrinsic::Unevaluable | Intrinsic::Threw(_) => return None,
                        Intrinsic::Applied | Intrinsic::Unhandled => Value::Unknown,
                    },
                    None => Value::Unknown,
                };
                emu.push(value);
                return Some(Step::Advance);
            };
            match init_owner(
                &field,
                &mut RunCtx::new(opts, statics, report, caches),
                depth,
            ) {
                TypeInit::Ready => {}
                TypeInit::Threw(exception) => return Some(Step::Throw(exception)),
                TypeInit::Stopped => return None,
            }
            if !may_read_static(&field, opts, report) {
                return None;
            }
            let value = statics.get_field(&field).value_copy();
            emu.push(value);
            pc + 1
        }
        OpCode::Ldsflda => {
            let field = static_field_operand(insn, generics, caches, opts.host.external)?;
            match init_owner(
                &field,
                &mut RunCtx::new(opts, statics, report, caches),
                depth,
            ) {
                TypeInit::Ready => {}
                TypeInit::Threw(exception) => return Some(Step::Throw(exception)),
                TypeInit::Stopped => return None,
            }
            if !may_read_static(&field, opts, report) {
                return None;
            }
            emu.push(Value::StaticRef(Box::new(field)));
            pc + 1
        }
        OpCode::Stsfld => {
            let value = emu.pop().value_copy();
            let field = static_field_operand(insn, generics, caches, opts.host.external)?;
            match init_owner(
                &field,
                &mut RunCtx::new(opts, statics, report, caches),
                depth,
            ) {
                TypeInit::Ready => {}
                TypeInit::Threw(exception) => return Some(Step::Throw(exception)),
                TypeInit::Stopped => return None,
            }
            statics.set_field(&field, value);
            pc + 1
        }
        // Instance-field read/write on a modeled object (or a value-type
        // array element accessed through its `ldelema` pointer).
        OpCode::Ldfld => {
            let field = caches.field_operand(insn, opts.host.external)?;
            let receiver = emu.pop();
            let obj = field_receiver(receiver, &field, emu)?;
            let value = obj.borrow().load(&field).value_copy();
            emu.push(value);
            pc + 1
        }
        OpCode::Stfld => {
            let field = caches.field_operand(insn, opts.host.external)?;
            let value = emu.pop().value_copy();
            let receiver = emu.pop();
            let obj = field_receiver(receiver, &field, emu)?;
            crate::provenance::write(&obj)?.store(&field, value);
            pc + 1
        }
        // `ldflda` — the address of a field, as a FieldRef pointer. Used to
        // access a value-type struct field in place or pass a field by ref.
        OpCode::Ldflda => {
            let field = caches.field_operand(insn, opts.host.external)?;
            let receiver = emu.pop();
            let obj = field_receiver(receiver, &field, emu)?;
            emu.push(Value::FieldRef(obj, field));
            pc + 1
        }
        // `box`/`unbox.any` are identity in our (already-unboxed) value model.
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
        // `castclass T`: the value itself when it is a `T` (or null). An
        // unknown value stays unknown, as an unmodeled call's result is taken
        // not to throw; a value known not to be a `T` (InvalidCastException)
        // or one whose type can't be told bails.
        OpCode::Castclass => {
            let value = emu.pop();
            if !matches!(value, Value::Null | Value::Unknown) {
                let target = casts::cast_target(insn)?;
                match casts::instance_of_memoized(&value, &target, caches) {
                    Some(true) => {}
                    Some(false) => {
                        return Some(Step::Throw(intrinsics::exceptions::runtime(
                            SystemType::InvalidCastException,
                        )))
                    }
                    None => return None,
                }
            }
            emu.push(value);
            pc + 1
        }
        // `isinst T`: the value when it is a `T`, else null. A bare scalar
        // standing for a boxed one (an unmodeled call's `object` result)
        // that is a `T` is boxed as the `T` it was found to be, so it is a
        // non-null reference (its own value may be 0, and the result usually
        // feeds a `brtrue`) that still unboxes to its value. Matched by
        // `object` or `ValueType` alone, its exact type isn't known.
        OpCode::Isinst => {
            let value = emu.pop();
            let target = casts::cast_target(insn)?;
            let result = match value {
                Value::Null => Value::Null,
                Value::Unknown => Value::Unknown,
                _ => match casts::instance_of_memoized(&value, &target, caches) {
                    Some(true) => match value {
                        Value::I32(_) | Value::I64(_) | Value::F64(..) => {
                            match boxing::boxed_type(&target) {
                                Some(ty @ crate::value::BoxedType::Primitive(_)) => {
                                    Value::boxed(ty, value)
                                }
                                _ => Value::Unknown,
                            }
                        }
                        _ => value,
                    },
                    Some(false) => Value::Null,
                    None => Value::Unknown,
                },
            };
            emu.push(result);
            pc + 1
        }
        // `sizeof T`: a primitive's size (`T` resolved through the frame's
        // instantiation). A struct's layout isn't modeled: unknown.
        OpCode::Sizeof => {
            use hao::dotnet::signature::{PrimitiveType, TypeSig};
            let size = casts::cast_target(insn)
                .and_then(|ty| match TypeSig::of_type(&ty) {
                    // Native integers and pointers are 64-bit.
                    TypeSig::Primitive(PrimitiveType::I | PrimitiveType::U) | TypeSig::Ptr(_) => {
                        Some(8)
                    }
                    TypeSig::Primitive(p) => p.size(),
                    _ => None,
                })
                .map_or(Value::Unknown, |n| Value::I32(n as i32));
            emu.push(size);
            pc + 1
        }
        // `newobj` of an in-module type: allocate the instance and run its
        // constructor over it. A BCL type we can't model yields an `Unknown`
        // instance (its ctor args consumed per the signature).
        OpCode::Ldftn | OpCode::Ldvirtftn => {
            delegates::load_function(insn, emu)?;
            pc + 1
        }
        OpCode::Newobj => {
            if delegates::construct(insn, emu).is_some() {
                return Some(Step::Advance);
            }
            let Operand::Token(token) = &insn.operand else {
                return None;
            };
            // A BCL type the interpreter models (a stream, a builder, a
            // collection, …) is built directly.
            if let Some(method) = caches.well_known_method(token) {
                if crate::purity::has_effect_or_reads_environment(method)
                    && refuse_impure(opts, report, || {
                        crate::Impurity::EffectOrEnvironment(method)
                    })
                {
                    return None;
                }
                let call = IntrinsicCall::new(emu, token, code, pc);
                let reentry = reentry::Reentry {
                    run: RunCtx::new(opts, statics, report, caches),
                    depth,
                    generics,
                };
                let ask = route::Ask::Construct;
                let asked = route::ask_intrinsic(ask, method, insn, call, reentry, true);
                if let Some(step) = asked.finish(emu, pending, report) {
                    return step;
                }
            }
            if caches.callee(token, opts.host.external).is_some() {
                match construct(
                    insn,
                    emu,
                    generics,
                    &mut RunCtx::new(opts, statics, report, caches),
                    depth,
                ) {
                    CallEval::Threw(exception, left) => {
                        *pending = left;
                        return Some(Step::Throw(exception));
                    }
                    CallEval::Unevaluable => return None,
                    CallEval::Value(_) | CallEval::Void => {}
                }
            } else {
                if refuse_impure(opts, report, || {
                    crate::Impurity::Unmodeled(unmodeled_callee(token))
                }) {
                    return None;
                }
                intrinsics::unmodeled_call(insn, emu, true, report, caches)?;
            }
            pc + 1
        }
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
            indirect::raw_memory(insn, emu, &opts.limits, report)?;
            pc + 1
        }
        // `constrained. T`, run with the `callvirt` it prefixes.
        OpCode::Constrained => return constrained::step(insn, emu, ctx),
        // A typed read or write through a pointer.
        OpCode::Ldobj | OpCode::Stobj | OpCode::Cpobj => {
            indirect::typed(insn, emu, statics)?;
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
        // `jmp method`: leave this method for `method`, which gets this
        // frame's arguments, and return what it returns.
        OpCode::Jmp => {
            if !emu.stack.is_empty() {
                return None;
            }
            let Operand::Token(token) = &insn.operand else {
                return None;
            };
            let method = caches.callee(token, opts.host.external)?;
            for arg in emu.args().to_vec() {
                emu.push(arg);
            }
            let mut site = CallSite::of(token, &method, emu, generics);
            // A vararg method passes its extra arguments on as well.
            let (vararg_types, vararg_values): (Vec<_>, Vec<_>) =
                emu.varargs().iter().cloned().unzip();
            for value in vararg_values {
                emu.push(value);
            }
            site.vararg_types = vararg_types;
            return match invoke(
                &method,
                site,
                emu,
                &mut RunCtx::new(opts, statics, report, caches),
                depth,
            ) {
                CallEval::Value(value) => Some(Step::Return(value)),
                CallEval::Void => Some(Step::Return(Value::Unknown)),
                CallEval::Unevaluable => None,
                CallEval::Threw(exception, left) => {
                    *pending = left;
                    Some(Step::Throw(exception))
                }
            };
        }
        _ => {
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
                && static_pointer_access(traits, insn.opcode, emu, statics)
            {
                return Some(Step::Advance);
            }
            // A write through a pointer we can't resolve would be dropped.
            if traits.writes_through_pointer()
                && !matches!(
                    emu.stack.iter().rev().nth(1),
                    Some(
                        Value::ElemRef(..)
                            | Value::LocalRef(_)
                            | Value::ArgRef(_)
                            | Value::FieldRef(..)
                    )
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
            pc + 1
        }
    };
    // Fall-through to the next instruction is the common case; distinguish it
    // from a real jump so the driver (and overrides) can treat it cheaply.
    Some(if next == pc + 1 {
        Step::Advance
    } else {
        Step::Jump(next)
    })
}

#[derive(Clone, Copy)]
pub(super) enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Evaluates a two-operand comparison branch and returns the next pc.
pub(super) fn branch_if(
    emu: &mut Emulator,
    insn: &Instruction,
    pc: usize,
    cmp: Cmp,
    unsigned: bool,
) -> Option<usize> {
    let b = emu.pop();
    let a = emu.pop();
    Some(if compare(&a, &b, cmp, unsigned)? {
        target(insn)?
    } else {
        pc + 1
    })
}

pub(super) fn compare(a: &Value, b: &Value, cmp: Cmp, unsigned: bool) -> Option<bool> {
    match (a, b) {
        (Value::I32(x), Value::I32(y)) => Some(cmp_int(*x as i64, *y as i64, cmp, unsigned, 32)),
        (Value::I64(x), Value::I64(y)) => Some(cmp_int(*x, *y, cmp, unsigned, 64)),
        // An `int32` against a native or 64-bit integer widens first: zero-
        // extended for the unsigned comparisons, sign-extended otherwise.
        (Value::I32(x), Value::I64(y)) => Some(cmp_int(widen(*x, unsigned), *y, cmp, unsigned, 64)),
        (Value::I64(x), Value::I32(y)) => Some(cmp_int(*x, widen(*y, unsigned), cmp, unsigned, 64)),
        // Float branches: the `.un` forms (`bge.un`/`bgt.un`/`ble.un`/`blt.un`)
        // are *unordered*, so a NaN operand makes them branch; the ordered forms
        // stay false on NaN (Rust's comparisons already give that). `beq`/`bne.un`
        // need no special-casing — Rust's `==`/`!=` already treat NaN as unequal.
        (Value::F64(x, _), Value::F64(y, _)) => {
            let unordered = unsigned && (x.is_nan() || y.is_nan());
            Some(match cmp {
                Cmp::Eq => x == y,
                Cmp::Ne => x != y,
                Cmp::Lt => x < y || unordered,
                Cmp::Le => x <= y || unordered,
                Cmp::Gt => x > y || unordered,
                Cmp::Ge => x >= y || unordered,
            })
        }
        // `beq`/`bne.un` on references compare by identity.
        _ => match cmp {
            Cmp::Eq => a.same_reference(b),
            Cmp::Ne => a.same_reference(b).map(|same| !same),
            _ => None,
        },
    }
}

fn widen(value: i32, unsigned: bool) -> i64 {
    if unsigned {
        value as u32 as i64
    } else {
        value as i64
    }
}

pub(super) fn cmp_int(a: i64, b: i64, cmp: Cmp, unsigned: bool, bits: u32) -> bool {
    if unsigned {
        let (ua, ub) = if bits == 32 {
            (a as u32 as u64, b as u32 as u64)
        } else {
            (a as u64, b as u64)
        };
        match cmp {
            Cmp::Eq => ua == ub,
            Cmp::Ne => ua != ub,
            Cmp::Lt => ua < ub,
            Cmp::Le => ua <= ub,
            Cmp::Gt => ua > ub,
            Cmp::Ge => ua >= ub,
        }
    } else {
        match cmp {
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
            Cmp::Lt => a < b,
            Cmp::Le => a <= b,
            Cmp::Gt => a > b,
            Cmp::Ge => a >= b,
        }
    }
}

/// Whether the run may read static `field`: any run but a
/// [`Purity::ArgumentsOnly`] one, which reads a field nothing writes once
/// its type is initialized (`initonly`, `const`, or one the caller vouches
/// for) and the statics of a type it is initializing. A refusal is recorded.
fn may_read_static(field: &StaticField, opts: VmOptions<'_>, report: &mut VmReport) -> bool {
    match opts.purity {
        Purity::Permissive | Purity::Strict => return true,
        Purity::ArgumentsOnly => {}
    }
    let fixed = {
        use hao::prelude::FieldFlags;
        let flags = field.field.get().flags;
        flags.intersects(FieldFlags::InitOnly | FieldFlags::Literal)
    };
    if fixed
        || opts.invariant_statics.is_some_and(|vouch| vouch(field))
        || crate::provenance::initializing_owner_of(&field.field)
    {
        return true;
    }
    report.impurity.get_or_insert_with(|| {
        let name = MemberToken::Field(field.field.clone()).display_name();
        Box::new(Impurity::StaticRead(name))
    });
    false
}

/// The absolute instruction index a single-target branch jumps to.
pub(super) fn target(insn: &Instruction) -> Option<usize> {
    match &insn.operand {
        Operand::Target(label) => Some(label.0),
        _ => None,
    }
}

/// `ldind`/`stind` through a static field's address ([`Value::StaticRef`]),
/// done against the static store. `false` when the instruction isn't one.
fn static_pointer_access(
    traits: opcodes::StepTraits,
    op: OpCode,
    emu: &mut Emulator,
    statics: &mut StaticStore,
) -> bool {
    let reads = traits.reads_through_pointer();
    let writes = traits.writes_through_pointer();
    if reads {
        if let Some(Value::StaticRef(field)) = emu.stack.last().cloned() {
            emu.pop();
            emu.push(crate::storage::loaded_by(op, statics.get_field(&field)));
            return true;
        }
    } else if writes {
        if let Some(Value::StaticRef(field)) = emu.stack.iter().rev().nth(1).cloned() {
            let value = emu.pop();
            emu.pop();
            statics.set_field(&field, value);
            return true;
        }
    }
    false
}
