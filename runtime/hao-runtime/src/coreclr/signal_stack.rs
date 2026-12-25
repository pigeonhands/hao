//! Gives a thread that enters .NET a signal stack its signal handler fits on.
//!
//! .NET learns of a null reference in managed code from a `SIGSEGV`, which it
//! turns into a `NullReferenceException`. Its handler runs on the thread's signal
//! stack and uses about 7 KiB of it, on top of what the kernel saves there: 1.5 KiB
//! to more than 3.5 KiB, depending on the processor's registers. .NET installs a
//! stack of at least 16 KiB on a thread that has none, but keeps one that is there,
//! and Rust gives every thread it starts one of 8 KiB. The handler can run past the
//! end of that, which ends the process instead of throwing.

use std::{cell::RefCell, ptr};

/// A smaller signal stack is replaced. .NET's own are not smaller.
const ENOUGH: usize = 16 * 1024;
/// The size of the stack installed instead.
const SIZE: usize = 64 * 1024;

/// A signal stack, with a page below it that can't be written to.
struct SignalStack {
    mapping: *mut libc::c_void,
    mapped: usize,
    /// The lowest address of the stack itself.
    lowest: *mut libc::c_void,
    /// The stack the thread had.
    replaced: libc::stack_t,
}

impl SignalStack {
    /// Replaces the calling thread's signal stack if it has one that is too
    /// small and isn't running on it. `None` if there is nothing to replace, or
    /// if the system refuses, which leaves the thread as it was.
    fn replace_small() -> Option<Self> {
        let current = current()?;
        let in_use = current.ss_flags & (libc::SS_DISABLE | libc::SS_ONSTACK) == 0;
        if !in_use || current.ss_size >= ENOUGH {
            return None;
        }
        // SAFETY: asks for a value.
        let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        let mapped = page + SIZE;
        // SAFETY: a new mapping, at an address the system picks.
        let mapping = unsafe {
            libc::mmap(
                ptr::null_mut(),
                mapped,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if mapping == libc::MAP_FAILED {
            return None;
        }
        let stack = Self {
            mapping,
            mapped,
            // SAFETY: the mapping is longer than a page.
            lowest: unsafe { mapping.byte_add(page) },
            replaced: current,
        };
        let new = libc::stack_t {
            ss_sp: stack.lowest,
            ss_flags: 0,
            ss_size: SIZE,
        };
        // SAFETY: the first page of the mapping, and a stack that stays mapped
        // until `drop` takes it out of use. Dropping `stack` unmaps it on failure.
        let installed = unsafe {
            libc::mprotect(mapping, page, libc::PROT_NONE) == 0
                && libc::sigaltstack(&new, ptr::null_mut()) == 0
        };
        installed.then_some(stack)
    }
}

impl Drop for SignalStack {
    /// Runs as the thread ends. Rust's own cleanup may have disabled the signal
    /// stack and freed the one this replaced by then, so that one is only put
    /// back if this one is still installed.
    fn drop(&mut self) {
        let installed = current().is_some_and(|current| {
            current.ss_flags & libc::SS_DISABLE == 0 && current.ss_sp == self.lowest
        });
        // SAFETY: the thread's previous signal stack, which nothing has replaced or
        // freed. The mapping is this value's own; if the stack can't be taken
        // out of use, it stays mapped.
        unsafe {
            if installed && libc::sigaltstack(&self.replaced, ptr::null_mut()) != 0 {
                return;
            }
            libc::munmap(self.mapping, self.mapped);
        }
    }
}

/// The calling thread's signal stack.
fn current() -> Option<libc::stack_t> {
    let mut current = std::mem::MaybeUninit::<libc::stack_t>::uninit();
    // SAFETY: only writes the thread's signal stack to `current`, if it succeeds.
    unsafe {
        (libc::sigaltstack(ptr::null(), current.as_mut_ptr()) == 0).then(|| current.assume_init())
    }
}

/// Makes sure the calling thread's signal stack is large enough for .NET, once
/// per thread. The larger one is freed when the thread ends.
pub(super) fn make_room_for_signals() {
    thread_local! {
        /// The outer `None` until the thread has been looked at.
        static STACK: RefCell<Option<Option<SignalStack>>> = const { RefCell::new(None) };
    }
    // Not possible on a thread whose thread-locals are gone: it is ending.
    let _ = STACK.try_with(|stack| {
        if let Ok(mut stack) = stack.try_borrow_mut() {
            stack.get_or_insert_with(SignalStack::replace_small);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The size of the thread's signal stack, 0 if it has none.
    fn size() -> usize {
        let current = current().unwrap();
        if current.ss_flags & libc::SS_DISABLE != 0 {
            return 0;
        }
        current.ss_size
    }

    fn install(memory: &mut [u8]) {
        let stack = libc::stack_t {
            ss_sp: memory.as_mut_ptr().cast(),
            ss_flags: 0,
            ss_size: memory.len(),
        };
        assert_eq!(unsafe { libc::sigaltstack(&stack, ptr::null_mut()) }, 0);
    }

    fn on_a_thread(test: impl FnOnce() + Send + 'static) {
        std::thread::spawn(test).join().unwrap();
    }

    #[test]
    fn a_thread_rust_started_gets_a_larger_signal_stack_once() {
        on_a_thread(|| {
            assert!(size() < ENOUGH, "Rust's own is {}", size());
            make_room_for_signals();
            assert_eq!(size(), SIZE);
            let first = current().unwrap().ss_sp;
            make_room_for_signals();
            assert_eq!(current().unwrap().ss_sp, first);
        });
    }

    #[test]
    fn the_replaced_signal_stack_is_put_back() {
        on_a_thread(|| {
            let before = current().unwrap();
            let larger = SignalStack::replace_small().unwrap();
            assert_eq!(size(), SIZE);
            drop(larger);
            assert_eq!(current().unwrap().ss_sp, before.ss_sp);
        });
    }

    #[test]
    fn a_large_or_missing_signal_stack_is_left_alone() {
        on_a_thread(|| {
            let own = current().unwrap();
            let mut large = vec![0; ENOUGH];
            install(&mut large);
            assert!(SignalStack::replace_small().is_none());
            assert_eq!(size(), ENOUGH);

            let mut none = own;
            none.ss_flags = libc::SS_DISABLE;
            assert_eq!(unsafe { libc::sigaltstack(&none, ptr::null_mut()) }, 0);
            assert!(SignalStack::replace_small().is_none());
            assert_eq!(size(), 0);
            assert_eq!(unsafe { libc::sigaltstack(&own, ptr::null_mut()) }, 0);
        });
    }
}
