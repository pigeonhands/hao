//! `Dictionary<TKey, TValue>`.

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::DictionaryTMethod;

use crate::emul::Emulator;
use crate::value::{zero_default, NativeObject, Value};

use super::super::{member_param_count, pop_deref, type_arg, write_ref};
use super::clr_equals;

/// A modeled `Dictionary<TKey, TValue>`. Entries live in slots; a removed slot
/// goes on a free list that the next insertion reuses (most recently freed
/// first), which is what decides the CLR's enumeration order after removals.
#[derive(Debug, Default)]
pub struct Dictionary {
    slots: Vec<Option<(Value, Value)>>,
    free: Vec<usize>,
}

impl Dictionary {
    /// The live entries, in enumeration order.
    pub fn entries(&self) -> impl Iterator<Item = &(Value, Value)> {
        self.slots.iter().flatten()
    }

    /// The slot holding `key`: `None` if the comparison can't be decided,
    /// `Some(None)` if the key is absent.
    fn find(&self, key: &Value) -> Option<Option<usize>> {
        for (i, slot) in self.slots.iter().enumerate() {
            if let Some((k, _)) = slot {
                if clr_equals(k, key)? {
                    return Some(Some(i));
                }
            }
        }
        Some(None)
    }

    fn insert_new(&mut self, key: Value, value: Value) {
        match self.free.pop() {
            Some(i) => self.slots[i] = Some((key, value)),
            None => self.slots.push(Some((key, value))),
        }
    }
}

impl NativeObject for Dictionary {
    fn type_name(&self) -> &'static str {
        "Dictionary`2"
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Add,
    SetItem,
    GetItem,
    ContainsKey,
    TryGetValue,
    Remove,
    Count,
    Clear,
}

pub(super) fn recognize(m: DictionaryTMethod) -> Option<Op> {
    use DictionaryTMethod as D;
    Some(match m {
        D::New | D::NewCapacity => return None,
        D::Add => Op::Add,
        D::SetItem => Op::SetItem,
        D::GetItem => Op::GetItem,
        D::ContainsKey => Op::ContainsKey,
        D::TryGetValue => Op::TryGetValue,
        D::Remove => Op::Remove,
        D::GetCount => Op::Count,
        D::Clear => Op::Clear,
    })
}

pub(super) fn apply(op: Op, emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    match op {
        // A null key throws; so does `Add` of a key already present.
        Op::Add | Op::SetItem => {
            let value = emu.pop();
            let key = non_null(emu.pop())?;
            with_dict(emu, |d| {
                match d.find(&key)? {
                    Some(i) if op == Op::SetItem => d.slots[i] = Some((key, value)),
                    Some(_) => return None,
                    None => d.insert_new(key, value),
                }
                Some(())
            })?;
        }
        // A missing key throws `KeyNotFoundException`.
        Op::GetItem => {
            let key = non_null(emu.pop())?;
            let value = with_dict(emu, |d| {
                let i = d.find(&key)??;
                d.slots[i].as_ref().map(|(_, v)| v.clone())
            })?;
            emu.push(value);
        }
        Op::ContainsKey => {
            let key = non_null(emu.pop())?;
            let found = with_dict(emu, |d| d.find(&key))?;
            emu.push(Value::I32(found.is_some() as i32));
        }
        // `TryGetValue(key, out value)`: on a miss the out slot gets
        // `default(TValue)`.
        Op::TryGetValue => {
            let out = emu.pop();
            let key = non_null(emu.pop())?;
            let found = with_dict(emu, |d| {
                Some(
                    d.find(&key)?
                        .and_then(|i| d.slots[i].as_ref().map(|(_, v)| v.clone())),
                )
            })?;
            let hit = found.is_some();
            let value = found.unwrap_or_else(|| {
                type_arg(callee, 1).map_or(Value::Unknown, |ty| zero_default(&ty))
            });
            write_ref(emu, &out, value)?;
            emu.push(Value::I32(hit as i32));
        }
        // Only `Remove(key)`; the `Remove(key, out value)` overload is left
        // unmodeled.
        Op::Remove => {
            if member_param_count(callee) != 1 {
                return None;
            }
            let key = non_null(emu.pop())?;
            let removed = with_dict(emu, |d| {
                let found = d.find(&key)?;
                if let Some(i) = found {
                    d.slots[i] = None;
                    d.free.push(i);
                }
                Some(found.is_some())
            })?;
            emu.push(Value::I32(removed as i32));
        }
        Op::Count => {
            let count = with_dict(emu, |d| Some(d.entries().count()))?;
            emu.push(Value::I32(count as i32));
        }
        Op::Clear => with_dict(emu, |d| {
            *d = Dictionary::default();
            Some(())
        })?,
    }
    Some(())
}

fn non_null(key: Value) -> Option<Value> {
    (key != Value::Null).then_some(key)
}

/// Pops the dictionary receiver and runs `f` over it.
fn with_dict<R>(emu: &mut Emulator, f: impl FnOnce(&mut Dictionary) -> Option<R>) -> Option<R> {
    match pop_deref(emu) {
        Value::Native(n) => n.with_mut::<Dictionary, _>(f)?,
        _ => None,
    }
}
