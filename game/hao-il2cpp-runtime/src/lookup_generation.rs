//! A counter for caches of failed lookups.
//!
//! A class or method that isn't found before the runtime has started may be
//! found once it has, so a cache that remembers failures (such as a binding
//! looked up every frame) keeps them only for the generation it saw them in.
//! The generation moves on when `il2cpp_init` finishes, after
//! [`Il2Cpp::init_standalone`](crate::Il2Cpp::init_standalone), and whenever
//! [`invalidate_failed_lookups`] is called.

use std::sync::atomic::{AtomicU64, Ordering};

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The current lookup generation: a failure remembered in an earlier one may
/// no longer hold.
pub fn lookup_generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// Starts a new lookup generation, so caches retry the lookups that failed
/// before, e.g. after a mod loaded code the runtime didn't have.
pub fn invalidate_failed_lookups() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidating_moves_the_generation_on() {
        let before = lookup_generation();
        invalidate_failed_lookups();
        assert!(lookup_generation() > before);
    }
}
