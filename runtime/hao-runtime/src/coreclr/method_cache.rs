//! What method lookups found, kept by what was asked for.

use std::{
    borrow::Borrow,
    collections::HashMap,
    ffi::c_void,
    hash::{Hash, Hasher},
    sync::Mutex,
};

use crate::error::{Error, Result};

/// Which loader helper resolves a method, part of a [`MethodQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum MethodLookup {
    /// `GetMethod`: `Type.GetType` by assembly-qualified name.
    ByTypeName,
    /// `GetMethodFromLoaded`: the type from the loaded assembly, method by name.
    FromLoaded,
    /// `FindMethodFromLoaded`: by name, parameter count and leading parameter
    /// types.
    ByArity { param_count: i32 },
    /// `GetFieldFromLoaded`: a field's descriptor (`method` holds the field
    /// name), not a method entry point.
    Field,
}

/// A method lookup, as its caller spells it: nothing is copied to ask the
/// cache about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct MethodQuery<'a> {
    pub lookup: MethodLookup,
    pub assembly: &'a str,
    pub type_name: &'a str,
    pub method: &'a str,
    /// The leading parameter types a `ByArity` lookup asks for, each full
    /// name followed by a newline; empty for none.
    pub leading_parameter_types: &'a str,
}

/// A [`MethodQuery`] the cache keeps.
#[derive(Debug, PartialEq, Eq)]
struct StoredQuery {
    lookup: MethodLookup,
    assembly: String,
    type_name: String,
    method: String,
    leading_parameter_types: String,
}

/// Something that reads as a [`MethodQuery`], so the map can be asked with a
/// borrowed query for an owned key.
trait AsQuery {
    fn query(&self) -> MethodQuery<'_>;
}

impl AsQuery for StoredQuery {
    fn query(&self) -> MethodQuery<'_> {
        MethodQuery {
            lookup: self.lookup,
            assembly: &self.assembly,
            type_name: &self.type_name,
            method: &self.method,
            leading_parameter_types: &self.leading_parameter_types,
        }
    }
}

impl AsQuery for MethodQuery<'_> {
    fn query(&self) -> MethodQuery<'_> {
        *self
    }
}

impl Hash for StoredQuery {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.query().hash(state);
    }
}

impl<'a> Borrow<dyn AsQuery + 'a> for StoredQuery {
    fn borrow(&self) -> &(dyn AsQuery + 'a) {
        self
    }
}

impl Hash for dyn AsQuery + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.query().hash(state);
    }
}

impl PartialEq for dyn AsQuery + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.query() == other.query()
    }
}

impl Eq for dyn AsQuery + '_ {}

/// What a lookup came to.
#[derive(Debug, Clone, Copy)]
enum Outcome {
    /// The method's entry point, which doesn't change.
    Found(usize),
    /// Nothing, when the runtime had loaded this many assemblies. It stays
    /// nothing until another one loads.
    Missing { assemblies_loaded: u64 },
}

/// Method entry points by the lookup that found them, and the lookups that
/// found nothing.
#[derive(Default)]
pub(super) struct MethodCache {
    outcomes: Mutex<HashMap<StoredQuery, Outcome>>,
}

impl MethodCache {
    /// The entry point `query` names: the remembered one, or what `lookup`
    /// returns (null for a method that isn't there, reported as `missing()`).
    ///
    /// `assemblies_loaded` is how many assemblies the runtime has loaded so
    /// far, when that is known. A lookup that found nothing isn't repeated
    /// while the count stands, since only a new assembly can change the
    /// answer; without a count every miss is looked up again.
    ///
    /// The lock isn't held during `lookup`, which runs managed code; two
    /// threads may both look up a new query, with the same result.
    pub fn get_or_lookup(
        &self,
        query: MethodQuery<'_>,
        assemblies_loaded: impl Fn() -> Option<u64>,
        lookup: impl FnOnce() -> Result<*const c_void>,
        missing: impl FnOnce() -> Error,
    ) -> Result<*const c_void> {
        let outcomes = || self.outcomes.lock().unwrap_or_else(|e| e.into_inner());
        // Read before the lookup: an assembly that loads during it makes the
        // remembered miss stale rather than current.
        let loaded = match outcomes().get(&query as &dyn AsQuery).copied() {
            Some(Outcome::Found(pointer)) => return Ok(pointer as *const c_void),
            Some(Outcome::Missing {
                assemblies_loaded: then,
            }) => {
                let loaded = assemblies_loaded();
                if loaded == Some(then) {
                    return Err(missing());
                }
                loaded
            }
            None => assemblies_loaded(),
        };
        let pointer = lookup()?;
        let outcome = match (pointer.is_null(), loaded) {
            (false, _) => Some(Outcome::Found(pointer as usize)),
            (true, Some(assemblies_loaded)) => Some(Outcome::Missing { assemblies_loaded }),
            (true, None) => None,
        };
        if let Some(outcome) = outcome {
            outcomes().insert(
                StoredQuery {
                    lookup: query.lookup,
                    assembly: query.assembly.to_string(),
                    type_name: query.type_name.to_string(),
                    method: query.method.to_string(),
                    leading_parameter_types: query.leading_parameter_types.to_string(),
                },
                outcome,
            );
        }
        match pointer.is_null() {
            true => Err(missing()),
            false => Ok(pointer),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn query(method: &str) -> MethodQuery<'_> {
        MethodQuery {
            lookup: MethodLookup::FromLoaded,
            assembly: "Game",
            type_name: "Game.Player",
            method,
            leading_parameter_types: "",
        }
    }

    /// Looks `method` up in `cache`, counting the lookups that ran in `ran`.
    fn ask(
        cache: &MethodCache,
        method: &str,
        assemblies_loaded: Option<u64>,
        found: usize,
        ran: &Cell<u32>,
    ) -> Result<*const c_void> {
        cache.get_or_lookup(
            query(method),
            || assemblies_loaded,
            || {
                ran.set(ran.get() + 1);
                Ok(found as *const c_void)
            },
            || Error::NotFound(method.to_string()),
        )
    }

    #[test]
    fn a_found_method_is_looked_up_once() {
        let (cache, ran) = (MethodCache::default(), Cell::new(0));
        for _ in 0..3 {
            assert_eq!(
                ask(&cache, "Jump", Some(4), 0x1000, &ran).unwrap() as usize,
                0x1000
            );
        }
        assert_eq!(ran.get(), 1);
        // A different query is its own entry.
        assert_eq!(
            ask(&cache, "Run", Some(4), 0x2000, &ran).unwrap() as usize,
            0x2000
        );
        assert_eq!(ran.get(), 2);
    }

    #[test]
    fn a_miss_is_remembered_until_an_assembly_loads() {
        let (cache, ran) = (MethodCache::default(), Cell::new(0));
        for _ in 0..3 {
            assert!(matches!(
                ask(&cache, "Jump", Some(4), 0, &ran),
                Err(Error::NotFound(_))
            ));
        }
        assert_eq!(
            ran.get(),
            1,
            "the miss was looked up again with nothing new loaded"
        );
        // Another assembly: the method may be there.
        assert_eq!(
            ask(&cache, "Jump", Some(5), 0x1000, &ran).unwrap() as usize,
            0x1000
        );
        assert_eq!(ran.get(), 2);
        assert_eq!(
            ask(&cache, "Jump", Some(6), 0x1000, &ran).unwrap() as usize,
            0x1000
        );
        assert_eq!(ran.get(), 2);
    }

    #[test]
    fn a_miss_is_not_remembered_without_a_load_count() {
        let (cache, ran) = (MethodCache::default(), Cell::new(0));
        for _ in 0..3 {
            assert!(ask(&cache, "Jump", None, 0, &ran).is_err());
        }
        assert_eq!(ran.get(), 3);
    }

    #[test]
    fn a_failed_lookup_is_not_remembered() {
        let cache = MethodCache::default();
        let failing = || {
            cache.get_or_lookup(
                query("Jump"),
                || Some(1),
                || Err(Error::Other("the loader isn't available".into())),
                || Error::NotFound("Jump".into()),
            )
        };
        assert!(matches!(failing(), Err(Error::Other(_))));
        assert!(matches!(failing(), Err(Error::Other(_))));
    }
}
