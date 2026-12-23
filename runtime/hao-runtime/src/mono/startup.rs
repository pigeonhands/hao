//! Telling a Mono that is still starting from one that has started.
//!
//! The root domain exists long before `mono_jit_init` returns: Mono makes it
//! before it loads its core library, and sets up threads and the managed heap
//! after that. Attaching a thread in between aborts the process. Two things
//! an embedder can read say how far the start has come:
//!
//! - The counter [`COLLECTIONS_COUNTER`] is registered once Mono has set up
//!   threads, attached the one it starts on and made the domain's first
//!   objects. From there on Mono starts threads of its own, and so another
//!   thread can be attached. Counters can be read without being attached.
//! - The core library joins the root domain's assemblies as the last step of
//!   starting the runtime. It is loaded before the hook that lists assemblies
//!   is in place, so Mono adds it by hand when everything else is done. Only
//!   an attached thread can look.

use std::ffi::{c_char, c_int, c_void, CStr};

use native::Library;

use super::{gc_region::GcRegionApi, Api, Ptr};

/// The first counter that `mono_gc_init` registers, whichever collector the
/// library was built with.
const COLLECTIONS_COUNTER: &CStr = c"Minor GC collections";

type CounterCallback = unsafe extern "C" fn(counter: Ptr, seen: *mut c_void) -> c_int;

/// The exports that tell how far Mono has started.
pub(super) struct StartupApi {
    counters_foreach: unsafe extern "C" fn(CounterCallback, *mut c_void),
    counter_get_name: unsafe extern "C" fn(Ptr) -> *const c_char,
    image_get_name: unsafe extern "C" fn(Ptr) -> *const c_char,
    assembly_name_new: unsafe extern "C" fn(*const c_char) -> Ptr,
    assembly_name_free: unsafe extern "C" fn(Ptr),
    assembly_loaded: unsafe extern "C" fn(Ptr) -> Ptr,
    thread_detach: unsafe extern "C" fn(Ptr),
}

/// What the registered counters say about the start.
enum Threads {
    /// Mono can't attach a thread yet.
    NotReady,
    /// Another thread can be attached.
    Ready,
    /// This Mono keeps no counters, so they say nothing.
    Unknown,
}

impl StartupApi {
    /// Finds the exports in `library`, or `None` if it lacks one of them.
    pub(super) fn resolve(library: &Library) -> Option<Self> {
        macro_rules! symbol {
            ($name:literal) => {
                // SAFETY: the field's type is the signature Mono's embedding
                // API gives the function.
                *unsafe { library.get($name) }.ok()?
            };
        }
        Some(Self {
            counters_foreach: symbol!("mono_counters_foreach"),
            counter_get_name: symbol!("mono_counter_get_name"),
            image_get_name: symbol!("mono_image_get_name"),
            assembly_name_new: symbol!("mono_assembly_name_new"),
            assembly_name_free: symbol!("mono_assembly_name_free"),
            assembly_loaded: symbol!("mono_assembly_loaded"),
            thread_detach: symbol!("mono_thread_detach"),
        })
    }

    /// Whether the runtime whose root domain is `domain` has finished
    /// starting. A Mono that can't tell counts as started. The calling
    /// thread is left attached or not, as it was.
    ///
    /// # Safety
    /// `domain` is the root domain of the runtime that `api`, `gc_regions`
    /// and `self` were resolved from.
    pub(super) unsafe fn has_started(
        &self,
        api: &Api,
        gc_regions: Option<&GcRegionApi>,
        domain: Ptr,
    ) -> bool {
        match self.threads() {
            Threads::NotReady => return false,
            Threads::Unknown => return true,
            Threads::Ready => {}
        }
        // SAFETY: Mono can attach threads by now, and `domain` is live.
        unsafe {
            if !(api.domain_get)().is_null() {
                super::attach_to_domain(api, gc_regions, domain);
                return self.core_library_is_listed(api);
            }
            // A thread takes the domain's default context when it is attached,
            // which may not be there yet. So this one is attached only to
            // look, and again by the caller once there is one to take.
            let thread = (api.thread_attach)(domain);
            let started = self.core_library_is_listed(api);
            (self.thread_detach)(thread);
            started
        }
    }

    fn threads(&self) -> Threads {
        struct Seen {
            counter_get_name: unsafe extern "C" fn(Ptr) -> *const c_char,
            any: bool,
            collections: bool,
        }
        unsafe extern "C" fn look(counter: Ptr, seen: *mut c_void) -> c_int {
            // SAFETY: the `Seen` passed below, which nothing else uses
            // meanwhile, and a counter Mono has registered.
            let (seen, name) = unsafe {
                let seen = &mut *seen.cast::<Seen>();
                let name = (seen.counter_get_name)(counter);
                (seen, name)
            };
            seen.any = true;
            // SAFETY: a counter's name is a C string that lives as long as it.
            seen.collections =
                !name.is_null() && unsafe { CStr::from_ptr(name) } == COLLECTIONS_COUNTER;
            // Zero ends the walk.
            c_int::from(!seen.collections)
        }
        let mut seen = Seen {
            counter_get_name: self.counter_get_name,
            any: false,
            collections: false,
        };
        // SAFETY: `look` takes what it is passed here, and unwinds nowhere.
        unsafe { (self.counters_foreach)(look, (&raw mut seen).cast()) };
        match seen {
            Seen {
                collections: true, ..
            } => Threads::Ready,
            Seen { any: true, .. } => Threads::NotReady,
            Seen { any: false, .. } => Threads::Unknown,
        }
    }

    /// Whether the core library is among the current domain's assemblies.
    /// This only looks through the list and loads nothing.
    ///
    /// # Safety
    /// The calling thread is attached to the runtime of `api` and `self`.
    unsafe fn core_library_is_listed(&self, api: &Api) -> bool {
        // SAFETY: the core library is loaded before threads are set up, and
        // is never unloaded. The name is this function's own to free: its
        // parts first, then the allocation that holds them.
        unsafe {
            let name = (self.assembly_name_new)((self.image_get_name)((api.get_corlib)()));
            if name.is_null() {
                return false;
            }
            let assembly = (self.assembly_loaded)(name);
            (self.assembly_name_free)(name);
            (api.free)(name);
            !assembly.is_null()
        }
    }
}
