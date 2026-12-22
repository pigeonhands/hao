use std::{
    fmt::Debug,
    hash::{Hash, Hasher},
};

use crate::sync::{self, Lock, ReadGuard, RidCell, Shared, WeakShared, WriteGuard};

#[cfg_attr(feature = "reflect", derive(facet::Facet))]
struct EntryInner<T> {
    rid: RidCell,
    value: Lock<T>,
}

/// A shared handle to a metadata entry (a type, method, field, ...).
///
/// Everything in a [`Module`](crate::Module) is handed out as an `Entry`:
/// cloning one is cheap and yields another handle to the *same* value (it wraps
/// `Rc<RefCell<_>>`, or `Arc<RwLock<_>>` with the `sync` feature). Read the value
/// with [`get`](Entry::get) and edit it in place with [`get_mut`](Entry::get_mut)
/// — so a reference obtained anywhere sees later edits. Entries compare and hash
/// by identity.
///
/// ```
/// use hao::prelude::{well_known::SystemType, *};
///
/// fn main() -> Result<(), hao::error::HaoError> {
///     let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
///     let object = module.corlib_type(SystemType::Object)?;
///     let ty = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Widget", Some(object)));
///
///     assert_eq!(ty.get().full_name(), "Demo.Widget"); // read through the handle
///     ty.get_mut().name = "Gadget".into();              // edit in place
///     assert_eq!(ty.get().full_name(), "Demo.Gadget");
///     Ok(())
/// }
/// ```
///
/// # Avoiding `BorrowMutError`
///
/// The guard from [`get`](Entry::get)/[`get_mut`](Entry::get_mut) keeps the
/// borrow alive until it is dropped. Because entries form a graph and the same
/// entry can be reached by more than one path, holding a guard while traversing
/// (or calling back into code that re-borrows the same entry) panics with
/// `BorrowMutError` — or, under the `sync` feature, deadlocks.
///
/// Keep borrows short. The scoped [`with`](Entry::with)/[`with_mut`](Entry::with_mut)
/// helpers run a closure with the borrow and drop it on return, so it can't
/// outlive the call; [`try_get`](Entry::try_get)/[`try_with`](Entry::try_with)
/// probe without panicking. Under `sync`, a panic while an entry is mutably
/// borrowed poisons its lock: `get`/`get_mut` still borrow it (the value may
/// be half edited), while the `try_` forms report it as unavailable. When walking into nested entries, clone the cheap
/// handle out and drop the borrow before recursing:
///
/// ```
/// use hao::prelude::{well_known::SystemType, *};
///
/// fn main() -> Result<(), hao::error::HaoError> {
///     let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
///     let object = module.corlib_type(SystemType::Object)?;
///     let ty = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Widget", Some(object)));
///
///     // Scoped borrow: no guard is left alive after the call.
///     let name = ty.with(|t| t.full_name());
///     assert_eq!(name, "Demo.Widget");
///     ty.with_mut(|t| t.name = "Gadget".into());
///     assert_eq!(ty.with(|t| t.full_name()), "Demo.Gadget");
///
///     // Clone handles out, then drop the borrow before touching them.
///     let methods = ty.with(|t| t.methods.clone());
///     for method in methods {
///         let _ = method.with(|m| m.name.clone());
///     }
///     Ok(())
/// }
/// ```
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Entry<T>(Shared<EntryInner<T>>);

impl<T> Entry<T> {
    /// Wraps `value` in a new handle, with [`rid`](Self::rid) 0 since it wasn't
    /// loaded from a row.
    pub fn new(value: T) -> Self {
        Self::with_rid(0, value)
    }

    pub(crate) fn with_rid(rid: u32, value: T) -> Self {
        Self(Shared::new(EntryInner {
            rid: RidCell::new(rid),
            value: Lock::new(value),
        }))
    }

    /// Borrows the value. Panics if it is currently mutably borrowed.
    #[inline(always)]
    pub fn get(&self) -> ReadGuard<'_, T> {
        sync::read(&self.0.value)
    }

    /// Mutably borrows the value. Panics if it is currently borrowed.
    #[inline(always)]
    pub fn get_mut(&self) -> WriteGuard<'_, T> {
        sync::write(&self.0.value)
    }

    /// Borrows the value, or `None` if it is currently mutably borrowed.
    #[inline(always)]
    pub fn try_get(&self) -> Option<ReadGuard<'_, T>> {
        sync::try_read(&self.0.value)
    }

    /// Mutably borrows the value, or `None` if it is currently borrowed.
    #[inline(always)]
    pub fn try_get_mut(&self) -> Option<WriteGuard<'_, T>> {
        sync::try_write(&self.0.value)
    }

    /// Borrows the value (shared) for the duration of `f` and returns its result.
    ///
    /// The borrow is released the moment `f` returns, so it can't outlive the
    /// call — convenient for reading an entry while traversing the graph. It does
    /// **not** make `f` re-entrancy-safe: the shared borrow is live throughout
    /// `f`, so a nested [`get_mut`](Self::get_mut)/[`with_mut`](Self::with_mut)
    /// on the same entry panics with `BorrowMutError` (or deadlocks under
    /// `sync`). A nested [`get`](Self::get)/`with` on it is fine without
    /// `sync` (many readers); under `sync` it can deadlock when another thread
    /// is waiting to write the entry, so don't rely on it there.
    #[inline(always)]
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&sync::read(&self.0.value))
    }

    /// Mutably borrows the value (exclusive) for the duration of `f` and returns
    /// its result.
    ///
    /// Like [`with`](Self::with) the borrow can't outlive the call, but the
    /// exclusive borrow is live throughout `f`, so **any** nested re-borrow of the
    /// same entry from inside `f` — [`get`](Self::get) or [`get_mut`](Self::get_mut),
    /// directly or through a callee resolving metadata — panics (or deadlocks
    /// under `sync`). To mutate an entry while `f` may touch it again, move the
    /// field out, run `f`, then put it back (as [`Entry::edit_body`] does for a
    /// method body), rather than holding this borrow across `f`.
    #[inline(always)]
    pub fn with_mut<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut sync::write(&self.0.value))
    }

    /// Like [`with`](Self::with), but returns `None` without calling `f` if the
    /// value is currently mutably borrowed, instead of panicking/blocking.
    #[inline(always)]
    pub fn try_with<R>(&self, f: impl FnOnce(&T) -> R) -> Option<R> {
        sync::try_read(&self.0.value).map(|v| f(&v))
    }

    /// Like [`with_mut`](Self::with_mut), but returns `None` without calling `f`
    /// if the value is currently borrowed, instead of panicking/blocking.
    #[inline(always)]
    pub fn try_with_mut<R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        sync::try_write(&self.0.value).map(|mut v| f(&mut v))
    }

    /// Replaces the value, returning the old one.
    pub fn replace(&self, value: T) -> T {
        std::mem::replace(&mut *self.get_mut(), value)
    }

    /// The row this entry was loaded from, or 0 if it was created after loading.
    #[inline(always)]
    pub fn rid(&self) -> u32 {
        self.0.rid.get()
    }

    /// Gives an entry created after loading a row id of the caller's
    /// choosing, so a tool that names entries by token can tell new ones
    /// apart. Writing ignores it: [`Module::write`](crate::Module::write)
    /// numbers the rows itself.
    pub fn set_rid(&self, rid: u32) {
        self.0.rid.set(rid)
    }

    /// Whether both handles point at the same entry (what `==` compares).
    #[inline(always)]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Shared::ptr_eq(&self.0, &other.0)
    }

    /// A [`WeakEntry`] to this entry, for back references that shouldn't keep it alive.
    pub fn downgrade(&self) -> WeakEntry<T> {
        WeakEntry(Shared::downgrade(&self.0))
    }

    #[inline(always)]
    pub(crate) fn key(&self) -> usize {
        Shared::as_ptr(&self.0) as *const () as usize
    }
}

impl<T: Default> Entry<T> {
    pub(crate) fn placeholder(rid: u32) -> Self {
        Self::with_rid(rid, T::default())
    }

    /// Resets the value, dropping the handles it holds, unless it is
    /// borrowed right now. A lock poisoned by a panic is reset too: entries
    /// are cleared to break their reference cycles, and one left alone would
    /// keep everything it points at alive.
    pub(crate) fn clear(&self) {
        if let Some(mut v) = sync::try_write_ignoring_poison(&self.0.value) {
            *v = T::default();
        }
    }
}

impl<T: Default> Default for Entry<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> Clone for Entry<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> PartialEq for Entry<T> {
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other)
    }
}

impl<T> Eq for Entry<T> {}

impl<T> Hash for Entry<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state)
    }
}

impl<T> Debug for Entry<T>
where
    T: EntryName,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = std::any::type_name::<T>()
            .rsplit("::")
            .next()
            .unwrap_or("?");
        match self.try_get() {
            Some(v) => write!(f, "{}({:?})", name, v.entry_name()),
            None => write!(f, "{}(<borrowed>)", name),
        }
    }
}

/// Short name used when debug printing an [`Entry`]. Keeps debug output
/// finite since entries form cycles.
pub trait EntryName {
    /// The name to show, e.g. a type's full name or a method's `Type::Method`.
    fn entry_name(&self) -> String;
}

/// A non-owning [`Entry`] handle, used for back references like a method's declaring type.
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct WeakEntry<T>(WeakShared<EntryInner<T>>);

impl<T> WeakEntry<T> {
    /// A handle that points at nothing; [`upgrade`](Self::upgrade) returns `None`.
    pub fn new() -> Self {
        Self(WeakShared::new())
    }

    /// The entry, or `None` if it was dropped (or this handle was never set).
    pub fn upgrade(&self) -> Option<Entry<T>> {
        self.0.upgrade().map(Entry)
    }

    /// Whether both handles point at the same entry, alive or dropped. Two
    /// handles that were never set are equal.
    ///
    /// ```
    /// use hao::dotnet::entries::{Entry, WeakEntry};
    ///
    /// let entry = Entry::new(1);
    /// assert!(entry.downgrade().ptr_eq(&entry.downgrade()));
    /// assert!(!entry.downgrade().ptr_eq(&Entry::new(1).downgrade()));
    /// assert!(WeakEntry::<i32>::new().ptr_eq(&WeakEntry::new()));
    /// ```
    pub fn ptr_eq(&self, other: &WeakEntry<T>) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl<T> Default for WeakEntry<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Clone for WeakEntry<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: EntryName> Debug for WeakEntry<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.upgrade() {
            Some(e) => write!(f, "Weak({:?})", e),
            None => write!(f, "Weak(<dropped>)"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Entry;

    #[test]
    fn with_reads_and_with_mut_mutates() {
        let entry = Entry::new(10i32);
        assert_eq!(entry.with(|v| *v), 10);
        entry.with_mut(|v| *v += 5);
        assert_eq!(entry.with(|v| *v), 15);
        // The return value flows straight back out.
        assert_eq!(entry.with_mut(|v| std::mem::replace(v, 0)), 15);
        assert_eq!(entry.with(|v| *v), 0);
    }

    #[test]
    fn try_with_runs_when_free() {
        let entry = Entry::new(7i32);
        assert_eq!(entry.try_with(|v| *v), Some(7));
        assert_eq!(entry.try_with_mut(|v| *v + 1), Some(8));
    }

    /// A panic while an entry is mutably borrowed poisons its lock; clearing
    /// must still empty it, or the reference cycle it is part of leaks.
    #[cfg(feature = "sync")]
    #[test]
    fn clear_empties_a_poisoned_entry() {
        let entry = Entry::new(vec![1, 2, 3]);
        let held = entry.clone();
        let panicked = std::thread::spawn(move || {
            let _guard = held.get_mut();
            panic!("poison the lock");
        })
        .join();
        assert!(panicked.is_err());
        assert!(entry.try_get().is_none(), "the lock is poisoned");

        entry.clear();
        assert!(entry.get().is_empty());
    }

    // Under `sync` the lock blocks rather than returning, so the
    // already-borrowed case can only be observed without the feature.
    #[cfg(not(feature = "sync"))]
    #[test]
    fn try_with_is_none_while_borrowed() {
        let entry = Entry::new(1i32);

        let read = entry.get();
        assert_eq!(entry.try_with(|v| *v), Some(1)); // shared borrows coexist
        assert_eq!(entry.try_with_mut(|v| *v), None); // but not a mutable one
        drop(read);

        let write = entry.get_mut();
        assert_eq!(entry.try_with(|v| *v), None);
        assert_eq!(entry.try_with_mut(|v| *v), None);
        drop(write);

        assert_eq!(entry.try_with_mut(|v| *v), Some(1));
    }
}
