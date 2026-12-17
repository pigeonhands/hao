//! `Queue<T>` and `Stack<T>`.

use std::collections::VecDeque;

use hao::prelude::well_known::{QueueTMethod, StackTMethod};

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::{Collection, NativeObject, Value};

use hao::dotnet::il::MemberToken;

use super::super::{pop_deref, type_arg};
use super::clr_equals;

/// A modeled `Queue<T>`: enumerates front (oldest) to back.
#[derive(Debug, Default)]
pub struct Queue {
    items: VecDeque<Value>,
    version: u64,
}

/// A modeled `Stack<T>`: enumerates top (newest) to bottom.
#[derive(Debug, Default)]
pub struct Stack {
    items: Vec<Value>,
    version: u64,
}

impl NativeObject for Queue {
    fn type_name(&self) -> &'static str {
        "Queue`1"
    }

    fn as_collection(&self) -> Option<&dyn Collection> {
        Some(self)
    }
}

impl Collection for Queue {
    fn items(&self) -> Vec<Value> {
        self.items.iter().cloned().collect()
    }

    fn version(&self) -> u64 {
        self.version
    }
}

impl NativeObject for Stack {
    fn type_name(&self) -> &'static str {
        "Stack`1"
    }

    fn as_collection(&self) -> Option<&dyn Collection> {
        Some(self)
    }
}

impl Collection for Stack {
    fn items(&self) -> Vec<Value> {
        self.items.iter().rev().cloned().collect()
    }

    fn version(&self) -> u64 {
        self.version
    }
}

/// The first element equal to `value` among `items`, or `None` if undecidable.
fn contains<'a>(mut items: impl Iterator<Item = &'a Value>, value: &Value) -> Option<bool> {
    items.try_fold(false, |found, item| Some(found || clr_equals(item, value)?))
}

// Taking from an empty queue or stack throws `InvalidOperationException`, so
// `Dequeue`/`Pop`/`Peek` abandon the run then.
pub(super) fn call_queue(
    m: QueueTMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<Intrinsic> {
    use QueueTMethod as Q;
    // The constructor runs through `newobj`.
    if m == Q::New {
        return Some(Intrinsic::Unhandled);
    }
    let elem = type_arg(callee, 0);
    let arg = match m {
        Q::Enqueue | Q::Contains => Some(emu.pop()),
        _ => None,
    };
    let pushed = with::<Queue, _>(emu, |q| {
        Some(match m {
            Q::New => return None,
            Q::Enqueue => {
                q.items.push_back(arg?);
                q.version += 1;
                None
            }
            Q::Dequeue => {
                let v = q.items.pop_front()?;
                q.version += 1;
                Some(v)
            }
            Q::Peek => Some(q.items.front()?.clone()),
            Q::Contains => Some(Value::I32(contains(q.items.iter(), &arg?)? as i32)),
            Q::GetCount => Some(Value::I32(q.items.len() as i32)),
            Q::Clear => {
                q.items.clear();
                q.version += 1;
                None
            }
            Q::ToArray => Some(Value::array(elem, q.items())),
        })
    })?;
    if let Some(v) = pushed {
        emu.push(v);
    }
    Some(Intrinsic::Applied)
}

pub(super) fn call_stack(
    m: StackTMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<Intrinsic> {
    use StackTMethod as S;
    // The constructor runs through `newobj`.
    if m == S::New {
        return Some(Intrinsic::Unhandled);
    }
    let elem = type_arg(callee, 0);
    let arg = match m {
        S::Push | S::Contains => Some(emu.pop()),
        _ => None,
    };
    let pushed = with::<Stack, _>(emu, |s| {
        Some(match m {
            S::New => return None,
            S::Push => {
                s.items.push(arg?);
                s.version += 1;
                None
            }
            S::Pop => {
                let v = s.items.pop()?;
                s.version += 1;
                Some(v)
            }
            S::Peek => Some(s.items.last()?.clone()),
            S::Contains => Some(Value::I32(contains(s.items.iter(), &arg?)? as i32)),
            S::GetCount => Some(Value::I32(s.items.len() as i32)),
            S::Clear => {
                s.items.clear();
                s.version += 1;
                None
            }
            S::ToArray => Some(Value::array(elem, s.items())),
        })
    })?;
    if let Some(v) = pushed {
        emu.push(v);
    }
    Some(Intrinsic::Applied)
}

fn with<T: NativeObject, R>(emu: &mut Emulator, f: impl FnOnce(&mut T) -> Option<R>) -> Option<R> {
    match pop_deref(emu) {
        Value::Native(n) => n.with_mut::<T, _>(f)?,
        _ => None,
    }
}
