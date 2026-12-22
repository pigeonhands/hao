//! `Dictionary<TKey, TValue>`.

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::{DictionaryTMethod, SystemCollectionsGenericType};

use crate::emul::Emulator;
use crate::intrinsics::{Intrinsic, Thrown};
use crate::value::{zero_default, NativeObject, Value};

use super::super::{exceptions, member_param_count, type_arg, write_ref};
use super::key_index::KeyIndex;
use super::{clr_equals, with_receiver, Located};

/// A modeled `Dictionary<TKey, TValue>`. Entries live in slots; a removed slot
/// goes on a free list that the next insertion reuses (most recently freed
/// first), which is what decides the CLR's enumeration order after removals.
#[derive(Debug, Default)]
pub struct Dictionary {
    slots: Vec<Option<(Value, Value)>>,
    /// Each slot's key's hash, when the key's class has its own
    /// `GetHashCode` (as .NET keeps it beside the entry).
    hashes: Vec<Option<i32>>,
    free: Vec<usize>,
    index: KeyIndex,
}

impl Dictionary {
    /// The live entries, in enumeration order.
    pub fn entries(&self) -> impl Iterator<Item = &(Value, Value)> {
        self.slots.iter().flatten()
    }

    /// The slot holding `key`: `None` if the comparison can't be decided,
    /// `Some(None)` if the key is absent. A scan of the slots (when the
    /// index can't tell) adds the slots compared to `work`.
    fn find(&self, key: &Value, work: &mut usize) -> Option<Option<usize>> {
        if let Some(found) = self.index.lookup(key) {
            return Some(found);
        }
        *work += self.slots.len();
        for (i, slot) in self.slots.iter().enumerate() {
            if let Some((k, _)) = slot {
                if clr_equals(k, key)? {
                    return Some(Some(i));
                }
            }
        }
        Some(None)
    }

    /// The slot holding `key`, as [`find`](Self::find) or as `located`
    /// already found it.
    fn locate(
        &self,
        key: &Value,
        located: Option<&Located>,
        work: &mut usize,
    ) -> Option<Option<usize>> {
        match located {
            Some(located) => Some(located.slot),
            None => self.find(key, work),
        }
    }

    /// Each live slot's index, key and stored hash.
    pub(crate) fn keyed_slots(&self) -> Vec<(usize, Value, Option<i32>)> {
        let slots = self.slots.iter().zip(&self.hashes).enumerate();
        slots
            .filter_map(|(i, (slot, hash))| Some((i, slot.as_ref()?.0.clone(), *hash)))
            .collect()
    }

    /// Adds `key` with `value` unless the key is there already: whether it
    /// was added, or `None` when the keys' equality can't be decided.
    pub(crate) fn add_new(&mut self, key: Value, value: Value) -> Option<bool> {
        if self.find(&key, &mut 0)?.is_some() {
            return Some(false);
        }
        self.insert_new(key, value, None);
        Some(true)
    }

    /// Adds `key` (with its stored `hash`) as a new entry.
    pub(crate) fn insert_new(&mut self, key: Value, value: Value, hash: Option<i32>) {
        let slot = self.free.pop().unwrap_or(self.slots.len());
        self.index.insert(&key, slot);
        if slot == self.slots.len() {
            self.slots.push(Some((key, value)));
            self.hashes.push(hash);
        } else {
            self.slots[slot] = Some((key, value));
            self.hashes[slot] = hash;
        }
    }
}

impl NativeObject for Dictionary {
    fn type_name(&self) -> &'static str {
        "Dictionary`2"
    }
}

pub(super) fn call(
    m: DictionaryTMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
    located: Option<&Located>,
) -> Option<Intrinsic> {
    use DictionaryTMethod as D;
    let hash = located.and_then(|l| l.hash);
    let mut work = 0;
    match m {
        // A null key throws; so does `Add` of a key already present.
        D::Add | D::SetItem => {
            let value = emu.pop();
            let key = non_null(emu.pop())?;
            with_receiver::<Dictionary, _>(emu, |d| {
                match d.locate(&key, located, &mut work)? {
                    Some(i) if matches!(m, D::SetItem) => d.slots[i] = Some((key, value)),
                    Some(_) => return None,
                    None => d.insert_new(key, value, hash),
                }
                Some(())
            })?;
        }
        // A missing key throws `KeyNotFoundException`; its message, which
        // names the key on .NET but not on .NET Framework, is left unknown.
        D::GetItem => {
            let key = non_null(emu.pop())?;
            let found = with_receiver::<Dictionary, _>(emu, |d| {
                match d.locate(&key, located, &mut work)? {
                    Some(i) => d.slots[i].as_ref().map(|(_, v)| Some(v.clone())),
                    None => Some(None),
                }
            })?;
            match found {
                Some(value) => emu.push(value),
                None => {
                    return Some(Intrinsic::Threw(Thrown::new(exceptions::runtime(
                        SystemCollectionsGenericType::KeyNotFoundException,
                    ))))
                }
            }
        }
        D::ContainsKey => {
            let key = non_null(emu.pop())?;
            let found =
                with_receiver::<Dictionary, _>(emu, |d| d.locate(&key, located, &mut work))?;
            emu.push(Value::I32(found.is_some() as i32));
        }
        // `TryGetValue(key, out value)`: on a miss the out slot gets
        // `default(TValue)`.
        D::TryGetValue => {
            let out = emu.pop();
            let key = non_null(emu.pop())?;
            let found = with_receiver::<Dictionary, _>(emu, |d| {
                Some(
                    d.locate(&key, located, &mut work)?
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
        D::Remove => {
            if member_param_count(callee) != 1 {
                return None;
            }
            let key = non_null(emu.pop())?;
            let removed = with_receiver::<Dictionary, _>(emu, |d| {
                let found = d.locate(&key, located, &mut work)?;
                if let Some(i) = found {
                    if let Some((key, _)) = &d.slots[i] {
                        d.index.remove(key);
                    }
                    d.slots[i] = None;
                    d.hashes[i] = None;
                    d.free.push(i);
                }
                Some(found.is_some())
            })?;
            emu.push(Value::I32(removed as i32));
        }
        D::GetCount => {
            let count = with_receiver::<Dictionary, _>(emu, |d| Some(d.entries().count()))?;
            emu.push(Value::I32(count as i32));
        }
        D::Clear => with_receiver::<Dictionary, _>(emu, |d| {
            *d = Dictionary::default();
            Some(())
        })?,
        // The constructors run through `newobj`.
        _ => return Some(Intrinsic::Unhandled),
    }
    emu.charge_work(work);
    Some(Intrinsic::Applied)
}

fn non_null(key: Value) -> Option<Value> {
    (key != Value::Null).then_some(key)
}
