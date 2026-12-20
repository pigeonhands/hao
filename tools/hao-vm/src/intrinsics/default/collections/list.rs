//! `List<T>`.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::ListTMethod;

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::{Collection, Native, NativeObject, Value};

use super::super::{deref, first_param_is, member_param_count, pop_deref, type_arg};
use super::{clr_equals, items_of, with_receiver, CollectionEnumerator, Located};

/// A modeled `List<T>`.
#[derive(Debug, Default)]
pub struct List {
    /// The elements, in order.
    pub items: Vec<Value>,
    version: u64,
}

impl List {
    /// A list of `items`.
    pub(crate) fn with_items(items: Vec<Value>) -> Self {
        List { items, version: 0 }
    }

    /// Replaces the elements, as a change to the list.
    pub(crate) fn replace_items(&mut self, items: Vec<Value>) {
        self.items = items;
        self.touch();
    }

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

/// Whether a collection constructor is the parameterless or the `(int
/// capacity)` overload.
pub(super) fn empty_or_capacity(callee: &MemberToken) -> bool {
    match member_param_count(callee) {
        0 => true,
        1 => first_param_is(callee, &TypeSig::INT32),
        _ => false,
    }
}

/// Pops a constructor's capacity argument, if the overload has one. A capacity
/// only sizes the backing store; a negative one throws in the CLR.
pub(super) fn pop_capacity(callee: &MemberToken, emu: &mut Emulator) -> Option<()> {
    if member_param_count(callee) == 1 && emu.pop().as_i32()? < 0 {
        return None;
    }
    Some(())
}

/// `new List<T>()`, `new List<T>(capacity)` or `new List<T>(IEnumerable<T>)`.
pub(super) fn construct(callee: &MemberToken, emu: &mut Emulator) -> Option<()> {
    let items = if empty_or_capacity(callee) {
        pop_capacity(callee, emu)?;
        Vec::new()
    } else {
        items_of(&emu.pop())?
    };
    emu.push(Value::Native(Native::new(List { items, version: 0 })));
    Some(())
}

pub(super) fn call(
    m: ListTMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
    located: Option<&Located>,
) -> Option<Intrinsic> {
    use ListTMethod as L;
    let position = |l: &List, value: &Value| match located {
        Some(located) => Some(located.slot),
        None => l.position(value),
    };
    // The operations that visit every element.
    if matches!(
        m,
        L::Insert | L::Remove | L::RemoveAt | L::Contains | L::IndexOf | L::Reverse | L::AddRange
    ) {
        let receiver_at = emu
            .stack
            .len()
            .checked_sub(member_param_count(callee) + 1)?;
        let receiver = deref(emu, emu.stack[receiver_at].clone());
        let len = match receiver {
            Value::Native(list) => list.with(|l: &List| l.items.len()).unwrap_or(0),
            _ => 0,
        };
        emu.charge_elements(len);
    }
    match m {
        L::Add => {
            let value = emu.pop();
            with_receiver::<List, _>(emu, |l| {
                l.items.push(value);
                l.touch();
                Some(())
            })?;
        }
        L::AddRange => {
            let items = items_of(&emu.pop())?;
            emu.allocate(items.len() * crate::emul::ELEMENT_BYTES)?;
            with_receiver::<List, _>(emu, |l| {
                l.items.extend(items);
                l.touch();
                Some(())
            })?;
        }
        L::Insert => {
            let value = emu.pop();
            let index = emu.pop().as_i32()?;
            with_receiver::<List, _>(emu, |l| {
                let index = usize::try_from(index)
                    .ok()
                    .filter(|&i| i <= l.items.len())?;
                l.items.insert(index, value);
                l.touch();
                Some(())
            })?;
        }
        L::Remove => {
            let value = emu.pop();
            let removed = with_receiver::<List, _>(emu, |l| {
                let found = position(l, &value)?;
                if let Some(i) = found {
                    l.items.remove(i);
                    l.touch();
                }
                Some(found.is_some())
            })?;
            emu.push(Value::I32(removed as i32));
        }
        L::RemoveAt => {
            let index = emu.pop().as_i32()?;
            with_receiver::<List, _>(emu, |l| {
                let index = usize::try_from(index).ok().filter(|&i| i < l.items.len())?;
                l.items.remove(index);
                l.touch();
                Some(())
            })?;
        }
        L::GetItem => {
            let index = emu.pop().as_i32()?;
            let item = with_receiver::<List, _>(emu, |l| {
                l.items.get(usize::try_from(index).ok()?).cloned()
            })?;
            emu.push(item);
        }
        L::SetItem => {
            let value = emu.pop();
            let index = emu.pop().as_i32()?;
            with_receiver::<List, _>(emu, |l| {
                let slot = l.items.get_mut(usize::try_from(index).ok()?)?;
                *slot = value;
                l.touch();
                Some(())
            })?;
        }
        L::GetCount => {
            let count = with_receiver::<List, _>(emu, |l| Some(l.items.len()))?;
            emu.push(Value::I32(count as i32));
        }
        L::Contains | L::IndexOf => {
            let value = emu.pop();
            let found = with_receiver::<List, _>(emu, |l| position(l, &value))?;
            emu.push(Value::I32(match (m, found) {
                (L::Contains, found) => found.is_some() as i32,
                (_, Some(i)) => i as i32,
                (_, None) => -1,
            }));
        }
        L::Clear => with_receiver::<List, _>(emu, |l| {
            l.items.clear();
            l.touch();
            Some(())
        })?,
        L::Reverse => with_receiver::<List, _>(emu, |l| {
            l.items.reverse();
            l.touch();
            Some(())
        })?,
        L::ToArray => {
            let items = with_receiver::<List, _>(emu, |l| Some(l.items.clone()))?;
            emu.push(Value::array(type_arg(callee, 0), items));
        }
        L::GetEnumerator => {
            let list = list_receiver(emu)?;
            emu.push(Value::Native(CollectionEnumerator::over(&list)?));
        }
        // The constructors run through `newobj`.
        L::New | L::NewCapacity | L::NewFrom => return Some(Intrinsic::Unhandled),
        // The members taking a delegate run in `list_callbacks`, before this.
        L::Sort
        | L::SortComparison
        | L::Find
        | L::FindIndex
        | L::FindAll
        | L::Exists
        | L::TrueForAll
        | L::RemoveAll
        | L::ForEach
        | L::ConvertAll => return Some(Intrinsic::Unhandled),
    }
    Some(Intrinsic::Applied)
}

fn list_receiver(emu: &mut Emulator) -> Option<Native> {
    let list = pop_deref(emu).into_native()?;
    list.with(|_: &List| ())?;
    Some(list)
}
