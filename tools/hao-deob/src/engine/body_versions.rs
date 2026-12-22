//! Telling whether method bodies changed, without comparing them.
//!
//! Whoever rewrites a module's bodies over many rounds (the per-method block
//! fixpoint) keeps a [`BodyVersions`] and notes each rewrite in it. A result
//! computed from some bodies takes a [`Stamp`] when it is computed, and is
//! still good for as long as none of those bodies was noted since.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use hao::dotnet::entries::{Entry, Method};

/// Tells one [`BodyVersions`] from another: a stamp only means something to
/// the one that issued it.
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// A count of the rewrites of a module's method bodies, and when each method
/// was last rewritten.
#[derive(Debug)]
pub struct BodyVersions {
    id: u64,
    now: Cell<u64>,
    /// When every body was last assumed rewritten.
    all_changed_at: Cell<u64>,
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
    changed_at: RefCell<HashMap<Entry<Method>, u64>>,
}

/// A moment in the life of one [`BodyVersions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    issuer: u64,
    version: u64,
}

impl Default for BodyVersions {
    fn default() -> Self {
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            now: Cell::new(0),
            all_changed_at: Cell::new(0),
            changed_at: RefCell::default(),
        }
    }
}

impl BodyVersions {
    /// A fresh count: nothing rewritten yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Notes that the body of `method` was rewritten.
    pub fn note_changed(&self, method: &Entry<Method>) {
        let now = self.now.get() + 1;
        self.now.set(now);
        self.changed_at.borrow_mut().insert(method.clone(), now);
    }

    /// Notes that any body may have been rewritten.
    pub fn note_all_changed(&self) {
        let now = self.now.get() + 1;
        self.now.set(now);
        self.all_changed_at.set(now);
        self.changed_at.borrow_mut().clear();
    }

    /// Identifies the stretch between two module-wide changes: it differs
    /// from every earlier one, of this count or another, once
    /// [`note_all_changed`](Self::note_all_changed) is called. A result from
    /// an earlier stretch is of no use any more.
    pub fn stretch(&self) -> (u64, u64) {
        (self.id, self.all_changed_at.get())
    }

    /// The current moment.
    pub fn stamp(&self) -> Stamp {
        Stamp {
            issuer: self.id,
            version: self.now.get(),
        }
    }

    /// Whether none of `methods` was noted as rewritten since `stamp` was
    /// taken. `false` for a stamp another [`BodyVersions`] issued.
    pub fn unchanged_since<'a>(
        &self,
        stamp: Stamp,
        methods: impl IntoIterator<Item = &'a Entry<Method>>,
    ) -> bool {
        if stamp.issuer != self.id || self.all_changed_at.get() > stamp.version {
            return false;
        }
        let changed_at = self.changed_at.borrow();
        methods
            .into_iter()
            .all(|method| changed_at.get(method).is_none_or(|&at| at <= stamp.version))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::prelude::*;

    fn two_methods() -> (Module, Entry<Method>, Entry<Method>) {
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("T", "H").unwrap();
        let add = |name: &str| {
            holder.add_method(Method::public_static(
                name,
                MethodSig::new_static(TypeSig::VOID, vec![]),
            ))
        };
        let (first, second) = (add("A"), add("B"));
        (module, first, second)
    }

    #[test]
    fn a_stamp_outlives_rewrites_of_other_methods_only() {
        let (_module, first, second) = two_methods();
        let versions = BodyVersions::new();
        let stamp = versions.stamp();
        versions.note_changed(&second);
        assert!(versions.unchanged_since(stamp, [&first]));
        assert!(!versions.unchanged_since(stamp, [&first, &second]));
        assert!(versions.unchanged_since(versions.stamp(), [&first, &second]));
    }

    #[test]
    fn a_module_wide_change_outdates_every_stamp() {
        let (_module, first, _) = two_methods();
        let versions = BodyVersions::new();
        let stamp = versions.stamp();
        versions.note_all_changed();
        assert!(!versions.unchanged_since(stamp, [&first]));
        assert!(versions.unchanged_since(versions.stamp(), [&first]));
    }

    #[test]
    fn another_counts_stamp_is_never_current() {
        let (_module, first, _) = two_methods();
        let stamp = BodyVersions::new().stamp();
        assert!(!BodyVersions::new().unchanged_since(stamp, [&first]));
    }
}
