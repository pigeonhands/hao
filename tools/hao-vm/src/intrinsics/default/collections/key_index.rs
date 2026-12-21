//! A hash index over a dictionary's keys or a set's elements, for the keys
//! whose default equality is plain value equality: strings, `int`, `long`
//! and `null`. A lookup it can't decide on its own (a key of another kind,
//! or `int` against `long`, whose equality isn't decided) falls back to a
//! scan of the slots.

use std::collections::HashMap;

use crate::value::{Value, VmString};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum IndexedKey {
    Null,
    Str(VmString),
    I32(i32),
    I64(i64),
}

impl IndexedKey {
    fn of(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Null => IndexedKey::Null,
            Value::Str(s) => IndexedKey::Str(s.clone()),
            Value::I32(v) => IndexedKey::I32(*v),
            Value::I64(v) => IndexedKey::I64(*v),
            _ => return None,
        })
    }
}

/// The slot of each indexed key, and how many live keys aren't indexed.
#[derive(Debug, Default)]
pub(super) struct KeyIndex {
    slots: HashMap<IndexedKey, usize>,
    int32_keys: usize,
    int64_keys: usize,
    unindexed: usize,
}

impl KeyIndex {
    /// Records `key`, newly stored in `slot`.
    pub(super) fn insert(&mut self, key: &Value, slot: usize) {
        match IndexedKey::of(key) {
            Some(indexed) => {
                self.count(&indexed, 1);
                self.slots.insert(indexed, slot);
            }
            None => self.unindexed += 1,
        }
    }

    /// Forgets `key`, removed from its slot.
    pub(super) fn remove(&mut self, key: &Value) {
        match IndexedKey::of(key) {
            Some(indexed) => {
                if self.slots.remove(&indexed).is_some() {
                    self.count(&indexed, -1);
                }
            }
            None => self.unindexed -= 1,
        }
    }

    fn count(&mut self, key: &IndexedKey, delta: isize) {
        let counter = match key {
            IndexedKey::I32(_) => &mut self.int32_keys,
            IndexedKey::I64(_) => &mut self.int64_keys,
            IndexedKey::Null | IndexedKey::Str(_) => return,
        };
        *counter = counter.wrapping_add_signed(delta);
    }

    /// The slot holding `key` (`Some(None)` when it is absent), or `None`
    /// when only a scan can tell: the key isn't indexable, or a stored key
    /// might be equal to it without being indexed.
    pub(super) fn lookup(&self, key: &Value) -> Option<Option<usize>> {
        let indexed = IndexedKey::of(key)?;
        let undecided = match indexed {
            IndexedKey::I32(_) => self.int64_keys,
            IndexedKey::I64(_) => self.int32_keys,
            IndexedKey::Null | IndexedKey::Str(_) => 0,
        };
        if self.unindexed > 0 || undecided > 0 {
            return None;
        }
        Some(self.slots.get(&indexed).copied())
    }
}
