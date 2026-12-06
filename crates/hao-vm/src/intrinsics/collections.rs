//! `System.Collections.Generic` intrinsics: iterating a known collection via
//! `IEnumerable<T>`/`IEnumerator<T>`, modeled over a [`Value::Array`].

use hao::prelude::well_known::{IEnumerableTMethod, IEnumeratorTMethod};

use crate::emul::Emulator;
use crate::value::{ArrayEnumerator, Native, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// `IEnumerable<T>.GetEnumerator()` over a known array.
    GetEnumerator,
    /// `IEnumerator<T>.MoveNext()`.
    MoveNext,
    /// `IEnumerator<T>.get_Current`.
    GetCurrent,
}

pub(super) fn recognize_enumerable(m: IEnumerableTMethod) -> Option<Op> {
    match m {
        IEnumerableTMethod::GetEnumerator => Some(Op::GetEnumerator),
    }
}

pub(super) fn recognize_enumerator(m: IEnumeratorTMethod) -> Option<Op> {
    match m {
        IEnumeratorTMethod::MoveNext => Some(Op::MoveNext),
        IEnumeratorTMethod::GetCurrent => Some(Op::GetCurrent),
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        // The receiver is a collection we model as a known array.
        Op::GetEnumerator => {
            let items = match emu.pop() {
                Value::Array(a) => a,
                _ => return None,
            };
            emu.push(Value::Native(Native::new(ArrayEnumerator::new(items))));
        }
        Op::MoveNext => {
            let more = enumerator(emu)?.with_mut::<ArrayEnumerator, _>(|e| e.move_next())?;
            emu.push(Value::I32(more as i32));
        }
        Op::GetCurrent => {
            // `with` -> None if not an ArrayEnumerator; `current` -> None if the
            // position is invalid (before first / past last). Either abandons.
            let current = enumerator(emu)?.with::<ArrayEnumerator, _>(|e| e.current())??;
            emu.push(current);
        }
    }
    Some(())
}

/// The native enumerator behind a popped receiver, or `None` if it isn't one.
fn enumerator(emu: &mut Emulator) -> Option<Native> {
    match emu.pop() {
        Value::Native(n) => Some(n),
        _ => None,
    }
}
