//! Which storage a guarded run may write.
//!
//! Every array, object and native object remembers the moment it was
//! allocated. A guarded run ([`guard_run`]) may write a static only while
//! the type that declares it is being initialized, and, when it guards the
//! heap too, only storage allocated since it started and not left behind in
//! a static by a type initializer that has finished. The first write it
//! refuses is kept as the run's [`Impurity`].
//!
//! The guard is per thread, as the values it watches are: they are `Rc`s and
//! never leave the thread that made them.

use std::cell::{Cell, RefCell, RefMut};

use hao::dotnet::entries::{Entry, Field, TypeDef};
use hao::dotnet::il::MemberToken;

use crate::purity::Impurity;

thread_local! {
    /// The allocation clock: it only moves forward, when a guarded run or a
    /// type initializer inside one starts or ends.
    static CLOCK: Cell<u64> = const { Cell::new(1) };
    /// How many guarded runs are in progress on this thread.
    static GUARDED: Cell<usize> = const { Cell::new(0) };
    static GUARDS: RefCell<Vec<Guard>> = const { RefCell::new(Vec::new()) };
}

/// The moment storage allocated now is stamped with.
pub(crate) fn now() -> u64 {
    CLOCK.with(Cell::get)
}

fn tick() -> u64 {
    CLOCK.with(|clock| {
        let next = clock.get() + 1;
        clock.set(next);
        next
    })
}

struct Guard {
    heap: bool,
    started: u64,
    /// The spans of the outermost type initializers that have finished: what
    /// was allocated in one may be held by a static.
    initialized: Vec<(u64, u64)>,
    /// The types being initialized, outermost first, and when the outermost
    /// began.
    initializing: Vec<Entry<TypeDef>>,
    initializing_since: u64,
    refused: Option<Impurity>,
}

/// A guarded run in progress; dropping it ends the guard.
pub(crate) struct RunGuard(());

impl Drop for RunGuard {
    fn drop(&mut self) {
        GUARDS.with(|guards| guards.borrow_mut().pop());
        GUARDED.with(|count| count.set(count.get() - 1));
    }
}

/// Starts guarding the run this thread is about to make: its static writes,
/// and with `heap` its writes to storage it didn't allocate.
pub(crate) fn guard_run(heap: bool) -> RunGuard {
    let started = tick();
    GUARDS.with(|guards| {
        guards.borrow_mut().push(Guard {
            heap,
            started,
            initialized: Vec::new(),
            initializing: Vec::new(),
            initializing_since: 0,
            refused: None,
        })
    });
    GUARDED.with(|count| count.set(count.get() + 1));
    RunGuard(())
}

fn with_guard<R>(f: impl FnOnce(&mut Guard) -> R) -> Option<R> {
    if GUARDED.with(Cell::get) == 0 {
        return None;
    }
    GUARDS.with(|guards| guards.borrow_mut().last_mut().map(f))
}

/// The run starts initializing `ty`: until [`initializer_done`], its statics
/// are the initializer's to write.
pub(crate) fn initializer_started(ty: &Entry<TypeDef>) {
    with_guard(|guard| {
        if guard.initializing.is_empty() {
            guard.initializing_since = tick();
        }
        guard.initializing.push(ty.clone());
    });
}

/// The initializer [`initializer_started`] announced has ended.
pub(crate) fn initializer_done() {
    with_guard(|guard| {
        guard.initializing.pop();
        if guard.initializing.is_empty() {
            guard.initialized.push((guard.initializing_since, tick()));
        }
    });
}

/// Whether the guarded run is initializing the type that declares `field`.
pub(crate) fn initializing_owner_of(field: &Entry<Field>) -> bool {
    with_guard(|guard| {
        let owner = field.get().declaring_type.upgrade();
        owner.is_some_and(|owner| guard.initializing.contains(&owner))
    })
    .unwrap_or(false)
}

/// Whether static `field` may be written now. A guarded run that may not
/// keeps the refusal.
pub(crate) fn may_write_static(field: &Entry<Field>) -> bool {
    if GUARDED.with(Cell::get) == 0 || initializing_owner_of(field) {
        return true;
    }
    refuse(|| Impurity::StaticWrite(MemberToken::Field(field.clone()).display_name()));
    false
}

/// Whether storage allocated at `born` may be written now. A guarded run
/// that may not keeps the refusal.
pub(crate) fn may_write_heap(born: u64) -> bool {
    with_guard(|guard| {
        let own = !guard.heap
            || (born >= guard.started
                && !guard
                    .initialized
                    .iter()
                    .any(|&(from, to)| from <= born && born < to));
        if !own {
            guard.refused.get_or_insert(Impurity::HeapWrite);
        }
        own
    })
    .unwrap_or(true)
}

/// Keeps `impurity` as what the guarded run was refused, unless it already
/// has one.
pub(crate) fn refuse(impurity: impl FnOnce() -> Impurity) {
    with_guard(|guard| {
        guard.refused.get_or_insert_with(impurity);
    });
}

/// Whether a guarded run is under way on this thread.
#[inline]
pub(crate) fn is_guarded() -> bool {
    GUARDED.with(Cell::get) != 0
}

/// What the guarded run was refused, if anything.
pub(crate) fn refused() -> Option<Impurity> {
    with_guard(|guard| guard.refused.clone()).flatten()
}

/// Storage stamped with the moment it was allocated.
pub(crate) trait Stamped {
    fn born(&self) -> u64;
}

/// `cell` borrowed to be written, or `None` when the guarded run may not
/// write it.
pub(crate) fn write<T: Stamped>(cell: &RefCell<T>) -> Option<RefMut<'_, T>> {
    if GUARDED.with(Cell::get) != 0 && !may_write_heap(cell.borrow().born()) {
        return None;
    }
    Some(cell.borrow_mut())
}
