//! `HashSet<T>`.

use hao::prelude::well_known::HashSetTMethod;

use crate::emul::Emulator;
use crate::value::{Collection, NativeObject, Value};

use super::super::pop_deref;
use super::clr_equals;

/// A modeled `HashSet<T>`, with the same slot-and-free-list layout as the
/// dictionary so enumeration order after removals matches the CLR's.
#[derive(Debug, Default)]
pub struct HashSet {
    slots: Vec<Option<Value>>,
    free: Vec<usize>,
    version: u64,
}

impl HashSet {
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Add,
    Remove,
    Contains,
    Count,
    Clear,
}

pub(super) fn recognize(m: HashSetTMethod) -> Option<Op> {
    use HashSetTMethod as H;
    Some(match m {
        H::New => return None,
        H::Add => Op::Add,
        H::Remove => Op::Remove,
        H::Contains => Op::Contains,
        H::GetCount => Op::Count,
        H::Clear => Op::Clear,
    })
}

pub(super) fn apply(op: Op, emu: &mut Emulator) -> Option<()> {
    let result = match op {
        Op::Add => {
            let value = emu.pop();
            with_set(emu, |s| {
                if s.find(&value)?.is_some() {
                    return Some(false);
                }
                match s.free.pop() {
                    Some(i) => s.slots[i] = Some(value),
                    None => s.slots.push(Some(value)),
                }
                s.version += 1;
                Some(true)
            })? as i32
        }
        Op::Remove => {
            let value = emu.pop();
            with_set(emu, |s| {
                let Some(i) = s.find(&value)? else {
                    return Some(false);
                };
                s.slots[i] = None;
                s.free.push(i);
                s.version += 1;
                Some(true)
            })? as i32
        }
        Op::Contains => {
            let value = emu.pop();
            with_set(emu, |s| s.find(&value))?.is_some() as i32
        }
        Op::Count => with_set(emu, |s| Some(s.slots.iter().flatten().count()))? as i32,
        Op::Clear => {
            with_set(emu, |s| {
                let version = s.version + 1;
                *s = HashSet {
                    version,
                    ..HashSet::default()
                };
                Some(())
            })?;
            return Some(());
        }
    };
    emu.push(Value::I32(result));
    Some(())
}

fn with_set<R>(emu: &mut Emulator, f: impl FnOnce(&mut HashSet) -> Option<R>) -> Option<R> {
    match pop_deref(emu) {
        Value::Native(n) => n.with_mut::<HashSet, _>(f)?,
        _ => None,
    }
}
