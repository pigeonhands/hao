//! `List<T>`.

use hao::dotnet::il::Instruction;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::ListTMethod;

use crate::emul::Emulator;
use crate::value::{Collection, Native, NativeObject, Value};

use super::super::{first_param_is, member_param_count, pop_deref};
use super::{clr_equals, items_of, CollectionEnumerator};

/// A modeled `List<T>`.
#[derive(Debug, Default)]
pub struct List {
    /// The elements, in order.
    pub items: Vec<Value>,
    version: u64,
}

impl List {
    fn touch(&mut self) {
        self.version += 1;
    }

    /// The index of the first element equal to `value`, or `None` if the
    /// comparison can't be decided; `Some(None)` when there is no such element.
    fn position(&self, value: &Value) -> Option<Option<usize>> {
        for (i, item) in self.items.iter().enumerate() {
            if clr_equals(item, value)? {
                return Some(Some(i));
            }
        }
        Some(None)
    }
}

impl NativeObject for List {
    fn type_name(&self) -> &'static str {
        "List`1"
    }

    fn as_collection(&self) -> Option<&dyn Collection> {
        Some(self)
    }
}

impl Collection for List {
    fn items(&self) -> Vec<Value> {
        self.items.clone()
    }

    fn version(&self) -> u64 {
        self.version
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Add,
    AddRange,
    Insert,
    Remove,
    RemoveAt,
    GetItem,
    SetItem,
    Count,
    Contains,
    IndexOf,
    Clear,
    Reverse,
    ToArray,
    GetEnumerator,
}

pub(super) fn recognize(m: ListTMethod) -> Option<Op> {
    use ListTMethod as L;
    Some(match m {
        L::New | L::NewCapacity | L::NewFrom => return None,
        L::Add => Op::Add,
        L::AddRange => Op::AddRange,
        L::Insert => Op::Insert,
        L::Remove => Op::Remove,
        L::RemoveAt => Op::RemoveAt,
        L::GetItem => Op::GetItem,
        L::SetItem => Op::SetItem,
        L::GetCount => Op::Count,
        L::Contains => Op::Contains,
        L::IndexOf => Op::IndexOf,
        L::Clear => Op::Clear,
        L::Reverse => Op::Reverse,
        L::ToArray => Op::ToArray,
        L::GetEnumerator => Op::GetEnumerator,
    })
}

/// Whether a collection constructor is the parameterless or the `(int
/// capacity)` overload.
pub(super) fn empty_or_capacity(insn: &Instruction) -> bool {
    match member_param_count(insn) {
        0 => true,
        1 => first_param_is(insn, &TypeSig::INT32),
        _ => false,
    }
}

/// Pops a constructor's capacity argument, if the overload has one. A capacity
/// only sizes the backing store; a negative one throws in the CLR.
pub(super) fn pop_capacity(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    if member_param_count(insn) == 1 && emu.pop().as_i32()? < 0 {
        return None;
    }
    Some(())
}

/// `new List<T>()`, `new List<T>(capacity)` or `new List<T>(IEnumerable<T>)`.
pub(super) fn construct(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let items = if empty_or_capacity(insn) {
        pop_capacity(insn, emu)?;
        Vec::new()
    } else {
        items_of(&emu.pop())?
    };
    emu.push(Value::Native(Native::new(List { items, version: 0 })));
    Some(())
}

pub(super) fn apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        Op::Add => {
            let value = emu.pop();
            with_list(emu, |l| {
                l.items.push(value);
                l.touch();
                Some(())
            })?;
        }
        Op::AddRange => {
            let items = items_of(&emu.pop())?;
            with_list(emu, |l| {
                l.items.extend(items);
                l.touch();
                Some(())
            })?;
        }
        Op::Insert => {
            let value = emu.pop();
            let index = emu.pop().as_i32()?;
            with_list(emu, |l| {
                let index = usize::try_from(index)
                    .ok()
                    .filter(|&i| i <= l.items.len())?;
                l.items.insert(index, value);
                l.touch();
                Some(())
            })?;
        }
        Op::Remove => {
            let value = emu.pop();
            let removed = with_list(emu, |l| {
                let found = l.position(&value)?;
                if let Some(i) = found {
                    l.items.remove(i);
                    l.touch();
                }
                Some(found.is_some())
            })?;
            emu.push(Value::I32(removed as i32));
        }
        Op::RemoveAt => {
            let index = emu.pop().as_i32()?;
            with_list(emu, |l| {
                let index = usize::try_from(index).ok().filter(|&i| i < l.items.len())?;
                l.items.remove(index);
                l.touch();
                Some(())
            })?;
        }
        Op::GetItem => {
            let index = emu.pop().as_i32()?;
            let item = with_list(emu, |l| l.items.get(usize::try_from(index).ok()?).cloned())?;
            emu.push(item);
        }
        Op::SetItem => {
            let value = emu.pop();
            let index = emu.pop().as_i32()?;
            with_list(emu, |l| {
                let slot = l.items.get_mut(usize::try_from(index).ok()?)?;
                *slot = value;
                l.touch();
                Some(())
            })?;
        }
        Op::Count => {
            let count = with_list(emu, |l| Some(l.items.len()))?;
            emu.push(Value::I32(count as i32));
        }
        Op::Contains | Op::IndexOf => {
            let value = emu.pop();
            let found = with_list(emu, |l| l.position(&value))?;
            emu.push(Value::I32(match (op, found) {
                (Op::Contains, found) => found.is_some() as i32,
                (_, Some(i)) => i as i32,
                (_, None) => -1,
            }));
        }
        Op::Clear => with_list(emu, |l| {
            l.items.clear();
            l.touch();
            Some(())
        })?,
        Op::Reverse => with_list(emu, |l| {
            l.items.reverse();
            l.touch();
            Some(())
        })?,
        Op::ToArray => {
            let items = with_list(emu, |l| Some(l.items.clone()))?;
            emu.push(Value::Array(std::rc::Rc::new(std::cell::RefCell::new(
                items,
            ))));
        }
        Op::GetEnumerator => {
            let list = list_receiver(emu)?;
            emu.push(Value::Native(CollectionEnumerator::over(&list)?));
        }
    }
    Some(())
}

fn list_receiver(emu: &mut Emulator) -> Option<Native> {
    match pop_deref(emu) {
        Value::Native(n) => n.with(|_: &List| ()).map(|_| n),
        _ => None,
    }
}

/// Pops the list receiver and runs `f` over it; `None` (abandon) if the
/// receiver isn't a modeled list or `f` declines.
fn with_list<R>(emu: &mut Emulator, f: impl FnOnce(&mut List) -> Option<R>) -> Option<R> {
    list_receiver(emu)?.with_mut::<List, _>(f)?
}
