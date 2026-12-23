//! Calls into in-module methods and constructors, and the field/method resolution they share.

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::entries::{Entry, Field, Method};
use hao::dotnet::il::{Instruction, MemberToken, Operand};

use super::{
    refuse_impure, run_frame_with, static_reads, Exit, FrameSetup, Instantiation, Limit, RunCaches,
    RunCtx, StaticField, Suspended,
};
use crate::emul::Emulator;
use crate::external::ExternalModules;
use crate::pinvoke::{ExternCall, ExternOutcome};
use crate::value::{Object, ObjectState, Value};

/// The field a field instruction's operand refers to: a FieldDef, or a
/// MemberRef to a field of an in-module type, as the IL of a generic type
/// reaches its own fields (`ldfld !0 class Box`1<!T>::Value`).
pub(super) fn field_operand(insn: &Instruction) -> Option<Entry<Field>> {
    match &insn.operand {
        Operand::Token(token) => field_of(token),
        _ => None,
    }
}

/// The static field a `ldsfld`/`stsfld`/`ldsflda` names, in its declaring
/// type's instantiation: that of the constructed type a member reference
/// names (`Guard<int>::K`, resolved through the frame), or the frame's own
/// for a field definition of a generic type named directly.
pub(super) fn static_field_operand(
    insn: &Instruction,
    generics: &Instantiation,
    caches: &mut RunCaches,
    external: Option<&dyn ExternalModules>,
) -> Option<StaticField> {
    let field = caches.field_operand(insn, external)?;
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let type_args = match token {
        MemberToken::MemberRef(r) => r.get().parent_type_args(),
        // A field named by its definition (the other tokens name no field):
        // of the frame's own type when that is generic.
        MemberToken::Field(_)
        | MemberToken::Method(_)
        | MemberToken::MethodSpec(_)
        | MemberToken::TypeDef(_)
        | MemberToken::TypeRef(_)
        | MemberToken::TypeSpec(_) => {
            let generic = field
                .get()
                .declaring_type
                .upgrade()
                .is_some_and(|ty| !ty.get().generic_params.is_empty());
            if generic {
                generics.type_args.clone()
            } else {
                Vec::new()
            }
        }
    };
    Some(StaticField::in_instantiation(field, type_args))
}

/// The FieldDef `token` names, directly or through a MemberRef on an
/// in-module type, matched by name and type.
pub(super) fn field_of(token: &MemberToken) -> Option<Entry<Field>> {
    match token {
        MemberToken::Field(f) => Some(f.clone()),
        MemberToken::MemberRef(r) => r.get().resolve_field(),
        MemberToken::Method(_)
        | MemberToken::MethodSpec(_)
        | MemberToken::TypeDef(_)
        | MemberToken::TypeRef(_)
        | MemberToken::TypeSpec(_) => None,
    }
}

/// The MethodDef a MemberRef to an in-module type's method names, matched
/// by name and full signature.
pub(super) fn method_of_ref(r: &Entry<hao::dotnet::entries::MemberRef>) -> Option<Entry<Method>> {
    r.get().resolve_method()
}

/// The object a `ldfld`/`stfld` operates on: a modeled object, or a value-type
/// struct reached through a managed pointer (an array element, another object's
/// field, or a local). In the pointer cases the zero-initialized struct is
/// promoted to a modeled object stored back in its slot on first access, so it
/// persists and aliases like the storage it stands for (the CLR accesses such a
/// struct in place, by managed pointer). `field`'s declaring type is the struct.
pub(super) fn field_receiver(
    receiver: Value,
    field: &Entry<Field>,
    emu: &mut Emulator,
) -> Option<Object> {
    match receiver {
        Value::Object(o) => Some(o),
        Value::ElemRef(arr, idx) => {
            if let Some(Value::Object(o)) = arr.borrow().get(idx) {
                return Some(o.clone());
            }
            let mut elems = crate::provenance::write(&arr)?;
            let slot = elems.get_mut(idx)?;
            let ty = field.get().declaring_type.upgrade()?;
            let obj: Object = Rc::new(RefCell::new(ObjectState::new(ty)));
            *slot = Value::Object(obj.clone());
            Some(obj)
        }
        Value::FieldRef(obj, slot_field) => {
            let ty = field.get().declaring_type.upgrade()?;
            let held = obj
                .borrow()
                .fields()
                .iter()
                .find_map(|(f, value)| match value {
                    Value::Object(held) if f.ptr_eq(&slot_field) => Some(held.clone()),
                    _ => None,
                });
            if held.is_some() {
                return held;
            }
            Some(crate::provenance::write(&obj)?.field_object(&slot_field, ty))
        }
        // The struct inside a box, through `unbox`.
        Value::BoxRef(b) => match &b.value {
            Value::Object(o) => Some(o.clone()),
            _ => None,
        },
        // A local or an argument, through `ldloca`/`ldarga`.
        pointer @ (Value::LocalRef(_) | Value::ArgRef(_)) => {
            if let Some(Value::Object(o)) = emu.load_through(&pointer) {
                return Some(o);
            }
            let ty = field.get().declaring_type.upgrade()?;
            let obj: Object = Rc::new(RefCell::new(ObjectState::new(ty)));
            emu.store_through(&pointer, Value::Object(obj.clone()))?;
            Some(obj)
        }
        _ => None,
    }
}

/// The in-module method a call token targets, resolving a generic instantiation
/// (`MethodSpec`, or a `MemberRef` on a generic type) to its definition. The
/// type arguments aren't part of the answer: a call takes them from the token
/// itself. `None` for a method of another assembly, and for a token that
/// names no method.
pub fn callee_method(
    token: &MemberToken,
) -> Option<hao::dotnet::entries::Entry<hao::dotnet::entries::Method>> {
    use hao::dotnet::entries::MethodDefOrRef;
    match token {
        MemberToken::Method(m) => Some(m.clone()),
        // A method of an in-module generic type, through its instantiation.
        MemberToken::MemberRef(r) => method_of_ref(r),
        MemberToken::MethodSpec(ms) => match &ms.get().method {
            MethodDefOrRef::Method(m) => Some(m.clone()),
            MethodDefOrRef::MemberRef(r) => method_of_ref(r),
        },
        MemberToken::Field(_)
        | MemberToken::TypeDef(_)
        | MemberToken::TypeRef(_)
        | MemberToken::TypeSpec(_) => None,
    }
}

/// Outcome of trying to interpret a `call` to an in-module method.
pub(super) enum CallEval {
    /// The callee returned this value.
    Value(Value),
    /// The callee returned void (ran for its effect on the static store).
    Void,
    /// The callee can't be interpreted — abandon the whole evaluation.
    Unevaluable,
    /// An exception left the callee, and the frames in the list, whose
    /// `finally`/`fault` blocks haven't run yet.
    Threw(Value, Vec<Suspended>),
}

/// Maps an [`ExternHandler`]'s [`ExternOutcome`] onto a [`CallEval`], folding the
/// `void`/value distinction: a `Value` on a void method is discarded, and an
/// `Unknown` result pushes `Unknown` (as any unmodeled call does).
pub(super) fn extern_outcome(outcome: ExternOutcome, returns_value: bool) -> CallEval {
    match outcome {
        ExternOutcome::Value(v) if returns_value => CallEval::Value(v),
        ExternOutcome::Value(_) => CallEval::Void,
        ExternOutcome::Unknown if returns_value => CallEval::Value(Value::Unknown),
        ExternOutcome::Unknown => CallEval::Void,
        ExternOutcome::Bail => CallEval::Unevaluable,
    }
}

/// How a call site calls its method, beyond the declared arguments.
#[derive(Debug, Default)]
pub(super) struct CallSite {
    /// The types of a vararg call's extra arguments, which sit on the stack
    /// above the declared ones and go to the callee's `arglist`.
    pub(super) vararg_types: Vec<hao::dotnet::signature::TypeSig>,
    /// The type arguments the callee runs under.
    pub(super) generics: Instantiation,
}

impl CallSite {
    /// The call site of `token` calling `callee`, from the frame `ctx` runs:
    /// its vararg types, and the instantiation the callee runs under.
    pub(super) fn of(
        token: &MemberToken,
        callee: &Entry<Method>,
        emu: &Emulator,
        caller: &Instantiation,
    ) -> CallSite {
        let vararg_types = token
            .with_method_sig(|sig| sig.varargs.clone())
            .unwrap_or_default();
        let receiver = callee
            .get()
            .signature
            .has_this()
            .then(|| {
                let above = callee.get().signature.params.len() + vararg_types.len();
                emu.stack
                    .len()
                    .checked_sub(above + 1)
                    .map(|i| &emu.stack[i])
            })
            .flatten();
        let generics = Instantiation::of_call(token, callee, caller, receiver);
        CallSite {
            vararg_types,
            generics,
        }
    }
}

/// A pointer to a caller's local or argument among a call's arguments, and
/// the one-slot cell passed in its place.
type SharedSlot = (Value, crate::value::Array);

/// Makes the `&local`/`&arg` pointers among `call_args` usable outside the
/// caller's frame, which they are relative to. A struct in the slot is
/// passed itself (the callee changes it in place); any other value goes
/// through a one-slot cell the callee reads and writes, which
/// [`store_back`] copies into the slot once the call returns (`ref`/`out`
/// parameters). Two pointers to one slot share a cell.
fn share_frame_slots(call_args: &mut [Value], emu: &Emulator) -> Vec<SharedSlot> {
    let mut shared: Vec<SharedSlot> = Vec::new();
    for arg in call_args {
        if matches!(arg, Value::LocalRef(_) | Value::ArgRef(_)) {
            let pointer = arg.clone();
            *arg = match emu.load_through(&pointer).unwrap_or(Value::Unknown) {
                obj @ Value::Object(_) => obj,
                value => {
                    let cell = match shared.iter().find(|(slot, _)| *slot == pointer) {
                        Some((_, cell)) => cell.clone(),
                        None => {
                            let cell = Rc::new(RefCell::new(vec![value].into()));
                            shared.push((pointer, cell.clone()));
                            cell
                        }
                    };
                    Value::ElemRef(cell, 0)
                }
            };
        }
    }
    shared
}

/// Copies each cell [`share_frame_slots`] made back into its slot.
fn store_back(shared: Vec<SharedSlot>, emu: &mut Emulator) {
    for (pointer, cell) in shared {
        let value = cell.borrow()[0].clone();
        emu.store_through(&pointer, value);
    }
}

/// Runs an in-module `method` called from `site`: pops its arguments (and
/// receiver, for an instance method, as argument 0 per ECMA-335) off the
/// stack, runs its body against the shared static store under the site's
/// instantiation, and reports the result.
pub(super) fn invoke(
    method: &Entry<Method>,
    site: CallSite,
    emu: &mut Emulator,
    run: &mut RunCtx<'_, '_>,
    depth: usize,
) -> CallEval {
    let opts = run.opts;
    let count = site.vararg_types.len();
    let varargs: Vec<_> = site
        .vararg_types
        .into_iter()
        .zip(emu.pop_many(count))
        .collect();
    if depth >= opts.limits.call_depth {
        run.report.limit_hit = Some(Limit::CallDepth);
        return CallEval::Unevaluable;
    }
    // Hold the entry borrowed and pass `&body` into `run` rather than cloning the
    // whole body on every (nested) dispatch; `run` clones lazily only under a
    // debugger. `emu`/`statics` are independent of this borrow.
    let m = method.get();
    let argc = m.signature.params.len() + usize::from(!m.is_static());
    let returns_value = !m.signature.ret.is_void();
    let Some(body) = m.body.as_ref() else {
        // No IL. A P/Invoke (`extern`) method is routed to the registered extern
        // handler if there is one; otherwise it stays unevaluable, as before.
        // The extern hook's signature has no room for a vararg call's extra
        // arguments, so such a call isn't made rather than made without them.
        if !varargs.is_empty() {
            return CallEval::Unevaluable;
        }
        if m.impl_map.is_some()
            && refuse_impure(opts, run.report, || {
                crate::Impurity::Extern(format!(
                    "{}::{}",
                    m.declaring_type
                        .upgrade()
                        .map_or_else(String::new, |t| t.get().full_name()),
                    m.name
                ))
            })
        {
            return CallEval::Unevaluable;
        }
        if let (Some(impl_map), Some(handler)) = (m.impl_map.as_ref(), opts.host.pinvoke) {
            let mut call_args = vec![Value::Unknown; argc];
            for slot in call_args.iter_mut().rev() {
                *slot = emu.pop();
            }
            // A pointer into the caller's frame or to a static means nothing
            // to the handler: it gets a pointer to a cell holding the
            // variable's value, stored back once the call returns.
            let frame_cells = share_frame_slots(&mut call_args, emu);
            let mut static_cells = Vec::new();
            for arg in &mut call_args {
                if let Value::StaticRef(field) = arg {
                    let field = (**field).clone();
                    let Some(held) = static_reads::read(&field, run) else {
                        return CallEval::Unevaluable;
                    };
                    let cell: crate::value::Array = Rc::new(RefCell::new(vec![held].into()));
                    *arg = Value::ElemRef(cell.clone(), 0);
                    static_cells.push((field, cell));
                }
            }
            let library = impl_map.scope.get().name.clone();
            let call = ExternCall {
                library: &library,
                entry_point: &impl_map.import_name,
                signature: &m.signature,
                args: &call_args,
            };
            let outcome = handler.call(&call);
            store_back(frame_cells, emu);
            for (field, cell) in static_cells {
                let value = cell.borrow()[0].clone();
                run.statics.set_field(&field, value);
            }
            return extern_outcome(outcome, returns_value);
        }
        return CallEval::Unevaluable;
    };

    // The arguments sit on top of the stack and the receiver beneath them, so a
    // single reverse-order pop fills `[this, params..]` (the receiver last). A
    // struct passed by value is the callee's own copy.
    let mut call_args = vec![Value::Unknown; argc];
    for slot in call_args.iter_mut().rev() {
        *slot = emu.pop().value_copy();
    }
    // A struct reached through `unbox` is passed as itself: the callee runs on
    // the boxed struct in place.
    for arg in &mut call_args {
        if let Value::BoxRef(b) = arg {
            if let Value::Object(o) = &b.value {
                *arg = Value::Object(o.clone());
            }
        }
    }
    let write_back = share_frame_slots(&mut call_args, emu);
    let setup = FrameSetup {
        varargs,
        generics: site.generics,
        creates_instance: false,
    };
    let result = run_frame_with(Some(method), body, call_args, setup, run, depth + 1);
    let has_write_back = !write_back.is_empty();
    store_back(write_back, emu);
    match result {
        // A real bail: the method couldn't be fully interpreted, so its side
        // effects are incomplete and any result untrustworthy — abandon the whole
        // evaluation rather than silently proceed with half-applied state.
        Exit::Bail | Exit::Unwound => CallEval::Unevaluable,
        // The callee's `finally` blocks run later, once a handler further out
        // is found, and a write they make through a `ref` to one of this
        // frame's locals would miss the copy back above.
        Exit::Throw(_, pending) if !pending.is_empty() && has_write_back => CallEval::Unevaluable,
        Exit::Throw(exception, pending) => CallEval::Threw(exception, pending),
        // Reached `ret`. A result that isn't known is pushed as `Unknown`, as
        // an unmodeled call's is: whatever depends on it (a branch, an index)
        // stops there, and whatever doesn't runs on.
        Exit::Return(v) if returns_value => CallEval::Value(v),
        Exit::Return(_) => CallEval::Void,
    }
}

/// Executes `newobj <ctor>` of an in-module type: allocates the instance, runs
/// its constructor over it (an instance method with the new object as `this`),
/// and pushes the constructed object.
pub(super) fn construct(
    insn: &Instruction,
    emu: &mut Emulator,
    caller: &Instantiation,
    run: &mut RunCtx<'_, '_>,
    depth: usize,
) -> CallEval {
    if depth >= run.opts.limits.call_depth {
        run.report.limit_hit = Some(Limit::CallDepth);
        return CallEval::Unevaluable;
    }
    construct_object(insn, emu, caller, run, depth).unwrap_or(CallEval::Unevaluable)
}

fn construct_object(
    insn: &Instruction,
    emu: &mut Emulator,
    caller: &Instantiation,
    run: &mut RunCtx<'_, '_>,
    depth: usize,
) -> Option<CallEval> {
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let ctor = run.caches.callee(token, run.opts.host.external)?;
    // Borrow the ctor's body for the nested `run` instead of deep-cloning it.
    let m = ctor.get();
    if m.is_static() {
        return None; // a constructor is an instance method
    }
    let body = m.body.as_ref()?;
    let nparams = m.signature.params.len();
    let ty = m.declaring_type.upgrade()?;

    // A generic type's instance keeps the arguments it was made with.
    let generics = Instantiation::of_call(token, &ctor, caller, None);
    let mut state = ObjectState::new(ty);
    state.type_args = generics.type_args.clone();
    let obj = Rc::new(RefCell::new(state));
    // The receiver is the freshly-made object (argument 0); only the declared
    // parameters are on the stack, so pop them into `call_args[1..]`.
    let mut call_args = vec![Value::Unknown; nparams + 1];
    for slot in call_args[1..].iter_mut().rev() {
        *slot = emu.pop().value_copy();
    }
    call_args[0] = Value::Object(obj.clone());
    // Run the constructor over the new object. A bail means it couldn't be fully
    // interpreted, so the instance is only partially initialized — abandon rather
    // than push a half-built object whose fields would read as misleading defaults.
    let setup = FrameSetup {
        varargs: Vec::new(),
        generics,
        creates_instance: true,
    };
    match run_frame_with(Some(&ctor), body, call_args, setup, run, depth + 1) {
        Exit::Return(_) => {
            emu.push(Value::Object(obj));
            Some(CallEval::Void)
        }
        Exit::Throw(exception, pending) => Some(CallEval::Threw(exception, pending)),
        Exit::Bail | Exit::Unwound => None,
    }
}
