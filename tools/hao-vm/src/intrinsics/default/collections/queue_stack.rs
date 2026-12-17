//! `Queue<T>` and `Stack<T>`.

use std::collections::VecDeque;

use hao::prelude::well_known::{QueueTMethod, StackTMethod};

use crate::emul::Emulator;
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueueOp {
    Enqueue,
    Dequeue,
    Peek,
    Contains,
    Count,
    Clear,
    ToArray,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StackOp {
    Push,
    Pop,
    Peek,
    Contains,
    Count,
    Clear,
    ToArray,
}

pub(super) fn recognize_queue(m: QueueTMethod) -> Option<QueueOp> {
    use QueueTMethod as Q;
    Some(match m {
        Q::New => return None,
        Q::Enqueue => QueueOp::Enqueue,
        Q::Dequeue => QueueOp::Dequeue,
        Q::Peek => QueueOp::Peek,
        Q::Contains => QueueOp::Contains,
        Q::GetCount => QueueOp::Count,
        Q::Clear => QueueOp::Clear,
        Q::ToArray => QueueOp::ToArray,
    })
}

pub(super) fn recognize_stack(m: StackTMethod) -> Option<StackOp> {
    use StackTMethod as S;
    Some(match m {
        S::New => return None,
        S::Push => StackOp::Push,
        S::Pop => StackOp::Pop,
        S::Peek => StackOp::Peek,
        S::Contains => StackOp::Contains,
        S::GetCount => StackOp::Count,
        S::Clear => StackOp::Clear,
        S::ToArray => StackOp::ToArray,
    })
}

/// The first element equal to `value` among `items`, or `None` if undecidable.
fn contains<'a>(mut items: impl Iterator<Item = &'a Value>, value: &Value) -> Option<bool> {
    items.try_fold(false, |found, item| Some(found || clr_equals(item, value)?))
}

// Taking from an empty queue or stack throws `InvalidOperationException`, so
// `Dequeue`/`Pop`/`Peek` abandon the run then.
pub(super) fn apply_queue(op: QueueOp, emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    let elem = type_arg(callee, 0);
    let arg = match op {
        QueueOp::Enqueue | QueueOp::Contains => Some(emu.pop()),
        _ => None,
    };
    let pushed = with::<Queue, _>(emu, |q| {
        Some(match op {
            QueueOp::Enqueue => {
                q.items.push_back(arg?);
                q.version += 1;
                None
            }
            QueueOp::Dequeue => {
                let v = q.items.pop_front()?;
                q.version += 1;
                Some(v)
            }
            QueueOp::Peek => Some(q.items.front()?.clone()),
            QueueOp::Contains => Some(Value::I32(contains(q.items.iter(), &arg?)? as i32)),
            QueueOp::Count => Some(Value::I32(q.items.len() as i32)),
            QueueOp::Clear => {
                q.items.clear();
                q.version += 1;
                None
            }
            QueueOp::ToArray => Some(Value::array(elem, q.items())),
        })
    })?;
    if let Some(v) = pushed {
        emu.push(v);
    }
    Some(())
}

pub(super) fn apply_stack(op: StackOp, emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    let elem = type_arg(callee, 0);
    let arg = match op {
        StackOp::Push | StackOp::Contains => Some(emu.pop()),
        _ => None,
    };
    let pushed = with::<Stack, _>(emu, |s| {
        Some(match op {
            StackOp::Push => {
                s.items.push(arg?);
                s.version += 1;
                None
            }
            StackOp::Pop => {
                let v = s.items.pop()?;
                s.version += 1;
                Some(v)
            }
            StackOp::Peek => Some(s.items.last()?.clone()),
            StackOp::Contains => Some(Value::I32(contains(s.items.iter(), &arg?)? as i32)),
            StackOp::Count => Some(Value::I32(s.items.len() as i32)),
            StackOp::Clear => {
                s.items.clear();
                s.version += 1;
                None
            }
            StackOp::ToArray => Some(Value::array(elem, s.items())),
        })
    })?;
    if let Some(v) = pushed {
        emu.push(v);
    }
    Some(())
}

fn with<T: NativeObject, R>(emu: &mut Emulator, f: impl FnOnce(&mut T) -> Option<R>) -> Option<R> {
    match pop_deref(emu) {
        Value::Native(n) => n.with_mut::<T, _>(f)?,
        _ => None,
    }
}
