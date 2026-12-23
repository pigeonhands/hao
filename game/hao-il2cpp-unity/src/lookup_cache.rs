//! Caches for things looked up by name in the runtime, usually once per frame:
//! a successful lookup is kept for good, a failed one until the runtime's
//! [`lookup_generation`] moves on.

use std::{
    any::TypeId,
    collections::HashMap,
    sync::{Mutex, OnceLock, RwLock},
};

use hao_il2cpp_runtime::{lookup_generation, Error, Result, SystemType};

/// Remembers a [`Error::NotFound`] for the lookup generation it happened in.
pub(crate) struct FailureCache(Mutex<Option<(u64, String)>>);

impl FailureCache {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// Runs `lookup`, unless it already failed to find its target in this
    /// generation: then that failure is returned again. Other errors aren't
    /// remembered.
    pub(crate) fn lookup<T>(&self, lookup: impl FnOnce() -> Result<T>) -> Result<T> {
        let generation = lookup_generation();
        if let Some((failed_in, what)) = &*self.lock() {
            if *failed_in == generation {
                return Err(Error::NotFound(what.clone()));
            }
        }
        let result = lookup();
        if let Err(Error::NotFound(what)) = &result {
            *self.lock() = Some((generation, what.clone()));
        }
        result
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<(u64, String)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The `System.Type` objects of Rust wrapper types. The runtime keeps the type
/// object of a class alive and never moves it, so the reference stays valid.
pub(crate) struct TypeObjectCache(RwLock<HashMap<TypeId, &'static TypeObject>>);

struct TypeObject {
    found: OnceLock<SystemType>,
    failure: FailureCache,
}

impl TypeObjectCache {
    pub(crate) fn new() -> Self {
        Self(RwLock::new(HashMap::new()))
    }

    /// The type object of `T`, found with `lookup` the first time.
    pub(crate) fn get<T: 'static>(
        &self,
        lookup: impl FnOnce() -> Result<SystemType>,
    ) -> Result<SystemType> {
        let key = TypeId::of::<T>();
        let known = self
            .0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .copied();
        let entry = known.unwrap_or_else(|| {
            *self
                .0
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_insert_with(|| {
                    Box::leak(Box::new(TypeObject {
                        found: OnceLock::new(),
                        failure: FailureCache::new(),
                    }))
                })
        });
        if let Some(found) = entry.found.get() {
            return Ok(*found);
        }
        let found = entry.failure.lookup(lookup)?;
        Ok(*entry.found.get_or_init(|| found))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use hao_il2cpp_runtime::{invalidate_failed_lookups, Object};

    use super::*;

    #[test]
    fn a_failed_lookup_is_retried_only_in_a_new_generation() {
        let cache = FailureCache::new();
        let lookups = Cell::new(0);
        let lookup = || {
            lookups.set(lookups.get() + 1);
            Err::<(), _>(Error::NotFound("Nowhere.Nothing".into()))
        };
        for _ in 0..3 {
            let error = cache.lookup(lookup).unwrap_err();
            assert!(matches!(error, Error::NotFound(what) if what == "Nowhere.Nothing"));
        }
        assert_eq!(lookups.get(), 1);

        invalidate_failed_lookups();
        assert!(cache.lookup(lookup).is_err());
        assert!(cache.lookup(lookup).is_err());
        assert_eq!(lookups.get(), 2);
    }

    #[test]
    fn other_errors_are_not_remembered() {
        let cache = FailureCache::new();
        let lookups = Cell::new(0);
        let lookup = || {
            lookups.set(lookups.get() + 1);
            Err::<(), _>(Error::Nul("Ns\0".into()))
        };
        assert!(cache.lookup(lookup).is_err());
        assert!(cache.lookup(lookup).is_err());
        assert_eq!(lookups.get(), 2);
    }

    #[test]
    fn type_objects_are_looked_up_once_per_type() {
        struct Player;
        struct Enemy;
        let cache = TypeObjectCache::new();
        let lookups = Cell::new(0);
        let type_at = |address: usize| {
            lookups.set(lookups.get() + 1);
            // SAFETY: only the address is read back.
            Ok(unsafe {
                SystemType::from_object(Object::from_ptr(address as *mut std::ffi::c_void))
            })
        };
        for _ in 0..3 {
            let player = cache.get::<Player>(|| type_at(0x10)).unwrap();
            let enemy = cache.get::<Enemy>(|| type_at(0x20)).unwrap();
            assert_eq!(player.as_object().as_ptr() as usize, 0x10);
            assert_eq!(enemy.as_object().as_ptr() as usize, 0x20);
        }
        assert_eq!(lookups.get(), 2);
    }
}
