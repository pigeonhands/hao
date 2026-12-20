//! Variable arguments (`__arglist`): the handle `arglist` gives a vararg
//! method, and the `System.ArgIterator` that walks it. Each argument comes
//! back as a TypedReference to a copy of it, typed as the call site passed it.

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::ArgIteratorMethod;

use super::{deref, write_ref};
use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::{Native, NativeObject, TypedReference, Value};

/// A `RuntimeArgumentHandle`: the arguments a vararg call passed after the
/// declared parameters, with their types.
#[derive(Debug, Clone)]
pub(crate) struct ArgumentHandle {
    args: Rc<[(TypeSig, Value)]>,
}

impl NativeObject for ArgumentHandle {
    fn type_name(&self) -> &'static str {
        "RuntimeArgumentHandle"
    }
}

/// The handle `arglist` pushes for a frame's variable arguments.
pub(crate) fn handle(varargs: &[(TypeSig, Value)]) -> Value {
    Value::Native(Native::new(ArgumentHandle {
        args: varargs.into(),
    }))
}

/// An `ArgIterator`: the arguments and how many have been taken.
#[derive(Debug)]
struct ArgIteratorState {
    args: Rc<[(TypeSig, Value)]>,
    next: usize,
}

impl NativeObject for ArgIteratorState {
    fn type_name(&self) -> &'static str {
        "ArgIterator"
    }
}

/// `newobj ArgIterator(handle)`: the iterator, as a value.
pub(super) fn construct(emu: &mut Emulator) -> Option<()> {
    let args = emu.pop().with_native(|h: &ArgumentHandle| h.args.clone())?;
    emu.push(Value::Native(Native::new(ArgIteratorState {
        args,
        next: 0,
    })));
    Some(())
}

/// `new ArgIterator(handle)` (a constructor call on a local's address),
/// `GetRemainingCount`, `GetNextArg` and `End`. The iterator is a struct, so
/// each method gets it by pointer.
pub(super) fn call(method: ArgIteratorMethod, emu: &mut Emulator) -> Option<Intrinsic> {
    use ArgIteratorMethod as A;
    match method {
        A::Ctor => {
            let handle = emu.pop();
            let iterator = emu.pop();
            let args = handle.with_native(|h: &ArgumentHandle| h.args.clone())?;
            let state = ArgIteratorState { args, next: 0 };
            write_ref(emu, &iterator, Value::Native(Native::new(state)))?;
            Some(Intrinsic::Applied)
        }
        A::GetRemainingCount => {
            let iterator = deref(emu, emu.peek());
            emu.pop();
            let remaining = iterator
                .with_native(|s: &ArgIteratorState| s.args.len() - s.next.min(s.args.len()))?;
            Some(Intrinsic::Value(Value::I32(remaining as i32)))
        }
        A::GetNextArg => {
            let iterator = deref(emu, emu.peek());
            emu.pop();
            let (ty, value) = iterator.with_native_mut(|s: &mut ArgIteratorState| {
                let arg = s.args.get(s.next).cloned();
                s.next += 1;
                arg
            })??;
            let cell = Rc::new(RefCell::new(vec![value].into()));
            let pointer = Value::ElemRef(cell, 0);
            Some(Intrinsic::Value(Value::TypedRef(Rc::new(TypedReference {
                pointer,
                ty,
            }))))
        }
        A::End => {
            emu.pop();
            Some(Intrinsic::Applied)
        }
    }
}
