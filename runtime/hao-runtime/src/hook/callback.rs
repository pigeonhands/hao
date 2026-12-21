//! The Rust side of a hook: the closure's trampoline and `Original`.

use std::{
    cell::{Cell, RefCell},
    marker::PhantomData,
    mem::MaybeUninit,
    sync::OnceLock,
};

use super::stub::CallOriginal;
use crate::call::{CallArgs, ClrAbi};

/// What a hook's stub passes to its trampoline. Leaked with the hook, whose
/// stub can still be running (or be called) after the hook is removed.
pub(super) struct HookContext<F> {
    pub(super) callback: F,
    /// `type::method`, for logs.
    pub(super) method: String,
    /// The target returns an object, whatever the closure calls it.
    pub(super) returns_object: bool,
    /// Set before the hook is applied.
    pub(super) original: OnceLock<OriginalCode>,
}

/// How to reach a hooked method's original code.
#[derive(Clone, Copy)]
pub(super) struct OriginalCode {
    /// The relocated start of the method, which continues after the patch.
    pub(super) code: usize,
    pub(super) call: CallOriginal,
}

/// The stub's locals a call goes through.
#[derive(Clone, Copy)]
struct Frame {
    /// Pins the object the original (or the callback) returned.
    root: *mut usize,
    /// The exception the original threw.
    pending: *mut usize,
}

thread_local! {
    /// The hook callbacks running on this thread, innermost last.
    static ACTIVE: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    static NEXT_ID: Cell<u64> = const { Cell::new(0) };
}

/// Marks a callback as running on this thread until dropped.
struct ActiveCallback(u64);

impl ActiveCallback {
    fn enter() -> Self {
        let id = NEXT_ID.get();
        NEXT_ID.set(id + 1);
        ACTIVE.with_borrow_mut(|active| active.push(id));
        Self(id)
    }

    fn is_running(id: u64) -> bool {
        ACTIVE.with_borrow(|active| active.contains(&id))
    }
}

impl Drop for ActiveCallback {
    fn drop(&mut self) {
        ACTIVE.with_borrow_mut(|active| {
            active.pop();
        });
    }
}

/// Calls the original, un-hooked code of a method from inside a
/// [`hook_method`](crate::Runtime::hook_method) callback. Its `call` takes the
/// same argument tuple as the callback (the instance first for instance
/// methods).
///
/// It belongs to the call it was passed to: it can't be sent to another thread,
/// and using one after its callback returned panics.
pub struct Original<Args, R> {
    code: OriginalCode,
    frame: Frame,
    callback_id: u64,
    _signature: PhantomData<fn(Args) -> R>,
}

impl<Args: CallArgs, R: ClrAbi> Original<Args, R> {
    /// Calls the original code with `args`.
    ///
    /// If it throws, this returns a zero value (a null object), and the
    /// exception goes on to the managed caller once the callback returns, in
    /// place of the callback's result. Calling the original again drops the
    /// exception of the call before.
    ///
    /// An object it returns stays alive, and in place, until the callback
    /// returns or calls the original again.
    ///
    /// # Panics
    /// When called after the callback it was passed to has returned.
    pub fn call(&self, args: Args) -> R {
        assert!(
            ActiveCallback::is_running(self.callback_id),
            "a hook's Original was used after its callback returned"
        );
        let slots = args.slots();
        let mut result = 0u64;
        // SAFETY: the hook checked `Args` and `R` against the method's real
        // signature, and the callback is running, so its stub's frame is live.
        unsafe {
            (self.code.call)(
                self.code.code,
                slots.as_ptr(),
                &mut result,
                self.frame.root,
                self.frame.pending,
            );
            read_slot(result)
        }
    }
}

/// The `R` in the low bytes of `slot`.
///
/// # Safety
/// Those bytes must be a valid `R`.
unsafe fn read_slot<R: ClrAbi>(slot: u64) -> R {
    const { assert!(size_of::<R>() <= 8, "a ClrAbi type is at most 8 bytes") };
    unsafe { (&raw const slot).cast::<R>().read_unaligned() }
}

/// A Rust closure usable as a hook for a method with arguments `Args` returning
/// `R`. Implemented for `Fn(args..., Original<(args...,), R>) -> R`, for 0 to 6
/// arguments.
///
/// The callback runs outside managed code, in preemptive GC mode (see
/// [`crate::gc_mode`]), like a P/Invoke: collections don't wait for it, and it
/// can make binding calls and resolve bindings. Object and `ref` arguments are
/// pinned while it runs. An object it gets elsewhere has to be kept alive by
/// other means, also to be returned.
///
/// A callback that panics is caught at the hook (unwinding into the managed
/// caller is undefined); the panic is logged and the original method runs with
/// the same arguments, so its result is returned instead — even if the callback
/// had already called the original before panicking.
pub trait HookCallback<Args, R>: Send + Sync + 'static {
    /// The function a hook's stub calls, taking the hook's context and the
    /// stub's two locals before the arguments.
    #[doc(hidden)]
    fn trampoline() -> usize;
}

/// Runs `callback` for one call of a hooked method.
unsafe fn run<F, Args: CallArgs + Copy, R: ClrAbi>(
    context: *const HookContext<F>,
    frame: Frame,
    args: Args,
    callback: impl FnOnce(&F, Original<Args, R>) -> R,
) -> R {
    // SAFETY: the stub was built with the address of its hook's leaked context.
    let context = unsafe { &*context };
    // The stub's unmanaged call left cooperative mode, whatever an enclosing
    // hook on this thread had marked.
    let _preemptive = crate::gc_mode::PreemptiveScope::enter();
    let code = *context
        .original
        .get()
        .expect("set before applying the hook");
    let active = ActiveCallback::enter();
    let original = || Original {
        code,
        frame,
        callback_id: active.0,
        _signature: PhantomData,
    };
    let hooked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        callback(&context.callback, original())
    }));
    let result = hooked.unwrap_or_else(|_| {
        tracing::error!(
            "hao-runtime: the hook callback for {} panicked; running the original",
            context.method
        );
        original().call(args)
    });
    if context.returns_object {
        let mut object = MaybeUninit::<usize>::zeroed();
        // SAFETY: the hook checked that `R` is pointer-sized; `root` is the
        // running stub's local.
        unsafe {
            object.as_mut_ptr().cast::<R>().write(result);
            frame.root.write(object.assume_init());
        }
    }
    result
}

macro_rules! arity {
    ($trampoline:ident; $($t:ident $v:ident),*) => {
        impl<F, $($t: ClrAbi,)* R: ClrAbi> HookCallback<($($t,)*), R> for F
        where
            F: Fn($($t,)* Original<($($t,)*), R>) -> R + Send + Sync + 'static,
        {
            fn trampoline() -> usize {
                $trampoline::<F, $($t,)* R> as *const () as usize
            }
        }

        #[allow(clippy::too_many_arguments)]
        unsafe extern "C" fn $trampoline<F, $($t,)* R>(
            context: *const HookContext<F>,
            root: *mut usize,
            pending: *mut usize,
            $($v: $t,)*
        ) -> R
        where
            $($t: ClrAbi,)*
            R: ClrAbi,
            F: Fn($($t,)* Original<($($t,)*), R>) -> R + Send + Sync + 'static,
        {
            unsafe {
                run(context, Frame { root, pending }, ($($v,)*), |callback, original| {
                    callback($($v,)* original)
                })
            }
        }
    };
}

arity!(trampoline0;);
arity!(trampoline1; A a);
arity!(trampoline2; A a, B b);
arity!(trampoline3; A a, B b, C c);
arity!(trampoline4; A a, B b, C c, D d);
arity!(trampoline5; A a, B b, C c, D d, E e);
arity!(trampoline6; A a, B b, C c, D d, E e, G g);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callbacks_nest_per_thread() {
        let outer = ActiveCallback::enter();
        let id = outer.0;
        {
            let inner = ActiveCallback::enter();
            assert!(ActiveCallback::is_running(inner.0));
            assert!(ActiveCallback::is_running(id));
        }
        assert!(ActiveCallback::is_running(id));
        assert!(!std::thread::spawn(move || ActiveCallback::is_running(id))
            .join()
            .unwrap());
        drop(outer);
        assert!(!ActiveCallback::is_running(id));
    }
}
