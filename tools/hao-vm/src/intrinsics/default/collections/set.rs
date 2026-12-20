//! `HashSet<T>`.

use hao::prelude::well_known::HashSetTMethod;

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::{Collection, NativeObject, Value};

use super::{clr_equals, with_receiver, Located};

/// A modeled `HashSet<T>`, with the same slot-and-free-list layout as the
/// dictionary so enumeration order after removals matches the CLR's.
#[derive(Debug, Default)]
pub struct HashSet {
    slots: Vec<Option<Value>>,
    /// Each slot's element's hash, when its class has its own `GetHashCode`.
    hashes: Vec<Option<i32>>,
    free: Vec<usize>,
    version: u64,
}

impl HashSet {
    fn locate(&self, value: &Value, located: Option<&Located>) -> Option<Option<usize>> {
        match located {
            Some(located) => Some(located.slot),
            None => self.find(value),
        }
    }

    /// Each live slot's index, element and stored hash.
    pub(crate) fn keyed_slots(&self) -> Vec<(usize, Value, Option<i32>)> {
        let slots = self.slots.iter().zip(&self.hashes).enumerate();
        slots
            .filter_map(|(i, (slot, hash))| Some((i, slot.clone()?, *hash)))
            .collect()
    }

    fn find(&self, value: &Value) -> Option<Option<usize>> {
        for (i, slot) in self.slots.iter().enumerate() {
            if let Some(v) = slot {
                if clr_equals(v, value)? {
                    return Some(Some(i));
                }
            }
        }
        Some(None)
    }
}

impl NativeObject for HashSet {
    fn type_name(&self) -> &'static str {
        "HashSet`1"
    }

    fn as_collection(&self) -> Option<&dyn Collection> {
        Some(self)
    }
}

impl Collection for HashSet {
    fn items(&self) -> Vec<Value> {
        self.slots.iter().flatten().cloned().collect()
    }

    fn version(&self) -> u64 {
        self.version
    }
}

pub(super) fn call(
    m: HashSetTMethod,
    emu: &mut Emulator,
    located: Option<&Located>,
) -> Option<Intrinsic> {
    use HashSetTMethod as H;
    let hash = located.and_then(|l| l.hash);
    let result = match m {
        H::Add => {
            let value = emu.pop();
            with_receiver::<HashSet, _>(emu, |s| {
                if s.locate(&value, located)?.is_some() {
                    return Some(false);
                }
                match s.free.pop() {
                    Some(i) => {
                        s.slots[i] = Some(value);
                        s.hashes[i] = hash;
                    }
                    None => {
                        s.slots.push(Some(value));
                        s.hashes.push(hash);
                    }
                }
                s.version += 1;
                Some(true)
            })? as i32
        }
        H::Remove => {
            let value = emu.pop();
            with_receiver::<HashSet, _>(emu, |s| {
                let Some(i) = s.locate(&value, located)? else {
                    return Some(false);
                };
                s.slots[i] = None;
                s.hashes[i] = None;
                s.free.push(i);
                s.version += 1;
                Some(true)
            })? as i32
        }
        H::Contains => {
            let value = emu.pop();
            with_receiver::<HashSet, _>(emu, |s| s.locate(&value, located))?.is_some() as i32
        }
        H::GetCount => {
            with_receiver::<HashSet, _>(emu, |s| Some(s.slots.iter().flatten().count()))? as i32
        }
        H::Clear => {
            with_receiver::<HashSet, _>(emu, |s| {
                let version = s.version + 1;
                *s = HashSet {
                    version,
                    ..HashSet::default()
                };
                Some(())
            })?;
            return Some(Intrinsic::Applied);
        }
        // The constructors run through `newobj`.
        _ => return Some(Intrinsic::Unhandled),
    };
    emu.push(Value::I32(result));
    Some(Intrinsic::Applied)
}
