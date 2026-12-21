//! Hook callbacks by the address of their hook's original-function stub.
//!
//! Every hooked call looks its callback up here, often many times a frame and
//! from several threads, while hooks are installed rarely and never removed. So
//! a lookup takes no lock: it probes an open-addressed table of atomics. Writers
//! serialise on a mutex and publish each slot's callback before its key; when
//! the table fills past half it is copied into one twice the size, which is
//! then swapped in. Old tables stay allocated (readers may still be probing
//! them), which costs at most as much again as the live table.

use std::{
    any::Any,
    ptr,
    sync::{
        atomic::{AtomicPtr, AtomicUsize, Ordering},
        Mutex,
    },
};

/// A registered callback, leaked so lookups can hand out `'static` borrows.
type Callback = &'static (dyn Any + Send + Sync);

const INITIAL_CAPACITY: usize = 16;

struct Slot {
    /// The stub address; 0 while the slot is free (no stub lives at address 0).
    stub: AtomicUsize,
    /// Points at a leaked [`Callback`]; set before `stub` is published.
    callback: AtomicPtr<Callback>,
}

struct Table {
    /// A power-of-two number of slots, at most half of them used.
    slots: Box<[Slot]>,
}

impl Table {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: (0..capacity)
                .map(|_| Slot {
                    stub: AtomicUsize::new(0),
                    callback: AtomicPtr::new(ptr::null_mut()),
                })
                .collect(),
        }
    }

    /// The slot holding `stub`, or the free slot where it belongs.
    fn slot_for(&self, stub: usize) -> &Slot {
        let mask = self.slots.len() - 1;
        // Stub addresses are aligned: take the top bits of a multiplicative hash.
        let bits = self.slots.len().trailing_zeros();
        let mut index = ((stub as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - bits)) as usize;
        loop {
            let slot = &self.slots[index];
            let found = slot.stub.load(Ordering::Acquire);
            if found == stub || found == 0 {
                return slot;
            }
            index = (index + 1) & mask;
        }
    }
}

/// The registry of hook callbacks; see the module docs.
pub(crate) struct HookRegistry {
    table: AtomicPtr<Table>,
    /// The number of registered stubs; also serialises writers.
    len: Mutex<usize>,
}

impl HookRegistry {
    pub(crate) const fn new() -> Self {
        Self {
            table: AtomicPtr::new(ptr::null_mut()),
            len: Mutex::new(0),
        }
    }

    /// Registers `callback` for `stub`, replacing any earlier one.
    pub(crate) fn register(&self, stub: usize, callback: Callback) {
        assert_ne!(stub, 0, "a hook stub can't be at address 0");
        let callback: *mut Callback = Box::leak(Box::new(callback));
        let mut len = self.len.lock().unwrap_or_else(|e| e.into_inner());
        let mut table = self.table.load(Ordering::Acquire);
        let needs_room = table.is_null() || (*len + 1) * 2 > unsafe { &*table }.slots.len();
        if needs_room {
            table = self.grow(table);
        }
        let slot = unsafe { &*table }.slot_for(stub);
        slot.callback.store(callback, Ordering::Release);
        if slot.stub.load(Ordering::Relaxed) == 0 {
            slot.stub.store(stub, Ordering::Release);
            *len += 1;
        }
    }

    /// Copies `old` (null for none yet) into a table twice its size and
    /// publishes it. Called with the writer lock held.
    fn grow(&self, old: *mut Table) -> *mut Table {
        let old = unsafe { old.as_ref() };
        let capacity = old.map_or(INITIAL_CAPACITY, |t| t.slots.len() * 2);
        let grown = Table::with_capacity(capacity);
        for slot in old.iter().flat_map(|t| t.slots.iter()) {
            let stub = slot.stub.load(Ordering::Relaxed);
            if stub != 0 {
                let target = grown.slot_for(stub);
                target
                    .callback
                    .store(slot.callback.load(Ordering::Relaxed), Ordering::Relaxed);
                target.stub.store(stub, Ordering::Relaxed);
            }
        }
        // The old table is leaked rather than freed: a reader may be probing it.
        let grown = Box::into_raw(Box::new(grown));
        self.table.store(grown, Ordering::Release);
        grown
    }

    /// The callback registered for `stub`, if it is an `F`.
    pub(crate) fn get<F: Any>(&self, stub: usize) -> Option<&'static F> {
        if stub == 0 {
            return None;
        }
        let table = unsafe { self.table.load(Ordering::Acquire).as_ref() }?;
        let slot = table.slot_for(stub);
        if slot.stub.load(Ordering::Acquire) != stub {
            return None;
        }
        let callback: Callback = unsafe { *slot.callback.load(Ordering::Acquire) };
        callback.downcast_ref::<F>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leak<T: Any + Send + Sync>(value: T) -> Callback {
        Box::leak(Box::new(value))
    }

    #[test]
    fn finds_each_callback_by_stub_across_growth() {
        let registry = HookRegistry::new();
        assert!(registry.get::<usize>(0x1000).is_none());
        for i in 0..1000usize {
            registry.register(0x1000 + i * 16, leak(i));
        }
        for i in 0..1000usize {
            assert_eq!(registry.get::<usize>(0x1000 + i * 16), Some(&i));
        }
        assert!(registry.get::<usize>(0x1008).is_none());
        assert!(registry.get::<usize>(0).is_none());
    }

    #[test]
    fn a_later_registration_replaces_the_earlier_one() {
        let registry = HookRegistry::new();
        registry.register(0x40, leak(1u32));
        registry.register(0x40, leak("second"));
        assert!(registry.get::<u32>(0x40).is_none());
        assert_eq!(registry.get::<&str>(0x40), Some(&"second"));
        assert_eq!(*registry.len.lock().unwrap(), 1);
    }

    #[test]
    fn lookups_race_registrations_without_losing_entries() {
        static REGISTRY: HookRegistry = HookRegistry::new();
        let readers: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(|| {
                    for _ in 0..200 {
                        for i in 0..64usize {
                            if let Some(value) = REGISTRY.get::<usize>(0x10_0000 + i * 32) {
                                assert_eq!(*value, i);
                            }
                        }
                    }
                })
            })
            .collect();
        for i in 0..64usize {
            REGISTRY.register(0x10_0000 + i * 32, leak(i));
        }
        for reader in readers {
            reader.join().unwrap();
        }
        for i in 0..64usize {
            assert_eq!(REGISTRY.get::<usize>(0x10_0000 + i * 32), Some(&i));
        }
    }
}
