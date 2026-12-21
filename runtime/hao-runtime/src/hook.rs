//! By-name hooking of managed methods on CoreCLR.
//!
//! [`Runtime::hook_method`](crate::Runtime::hook_method) resolves a method by its
//! `Ns.Type::Method` name through the loader's find-method path, follows the
//! precode to its JIT-compiled native body, and installs an inline hook with a
//! typed closure — the same ergonomics as `hao-il2cpp-runtime`'s `method.hook`.
//! The closure receives the arguments (the instance first for instance methods,
//! as a [`ClrObject`]) and an [`Original`] for calling the method's original
//! code. For a hand-written detour, [`Runtime::hook_method_raw`](crate::Runtime::hook_method_raw)
//! installs it the same way.
//!
//! Unlike the pre-load IL rewrite (`rewrite::patch_call`, or the `hook_managed`
//! example, which edit a method's IL before it is ever JIT-compiled), this hooks
//! a method that is *already compiled*, so it works on methods an app loaded
//! itself. The method must have been JIT-compiled first (resolving its pointer
//! does this). Tiered recompilation that later replaces the body can bypass the
//! inline patch.
//!
//! x86-64 + `coreclr` only.

use std::{any::Any, marker::PhantomData, sync::RwLock};

use crate::{
    call::{CallArgs, ClrAbi},
    jit, Error, Result, Runtime,
};

/// An applied method hook. Dropping it leaves the hook in place; call
/// [`remove`](Self::remove) to restore the method's original code.
pub struct MethodHook(hooking::Hook<'static>);

impl MethodHook {
    /// Removes the hook, so calls run the method's original code again.
    pub fn remove(mut self) -> Result<()> {
        unsafe { self.0.remove_hook() }.map_err(|e| Error::Other(format!("removing hook: {e:?}")))
    }
}

/// Calls the original, un-hooked code of a method from inside a
/// [`hook_method`](Runtime::hook_method) callback. Its `call` takes the same
/// argument tuple as the callback (the instance first for instance methods).
pub struct Original<Args, R> {
    code: usize,
    _marker: PhantomData<fn(Args) -> R>,
}

impl<Args: CallArgs, R: ClrAbi> Original<Args, R> {
    /// Calls the original code with `args`.
    pub fn call(&self, args: Args) -> R {
        // The original-function call stub runs the displaced prologue and jumps
        // back past the patch, so this reaches the real method body.
        unsafe { args.call::<R>(self.code) }
    }
}

/// A Rust closure usable as a hook for a method with arguments `Args` returning
/// `R`. Implemented for `Fn(args..., Original<(args...,), R>) -> R`, for 0 to 6
/// arguments.
///
/// The callback runs in cooperative GC mode (see [`crate::gc_mode`]): binding
/// calls inside it call managed code directly, and bindings it uses must be
/// resolved beforehand with [`Runtime::resolve_all`].
///
/// A callback that panics is caught at the hook (unwinding into the managed
/// caller is undefined); the panic is logged and the original method runs with
/// the same arguments, so its result is returned instead — even if the callback
/// had already called the original before panicking.
pub trait HookCallback<Args, R>: Any + Send + Sync + 'static {
    #[doc(hidden)]
    fn trampoline() -> *mut u8;
}

// Callbacks by the address of their hook's original-function call stub, which
// `original_function_ptr()` returns inside the trampoline. `Box::leak`'d so the
// borrow is genuinely `'static`.
type Callbacks = RwLock<Vec<(usize, &'static (dyn Any + Send + Sync))>>;
static CALLBACKS: Callbacks = RwLock::new(Vec::new());

fn register<F: Any + Send + Sync>(stub: usize, callback: F) {
    let callback: &'static (dyn Any + Send + Sync) = Box::leak(Box::new(callback));
    CALLBACKS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .push((stub, callback));
}

fn callback<F: Any>(stub: usize) -> Option<&'static F> {
    CALLBACKS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .rev()
        .find(|(s, _)| *s == stub)
        .and_then(|(_, c)| c.downcast_ref::<F>())
}

macro_rules! arity {
    ($trampoline:ident; $($t:ident $v:ident),*) => {
        impl<F, $($t: ClrAbi,)* R: ClrAbi> HookCallback<($($t,)*), R> for F
        where
            F: Fn($($t,)* Original<($($t,)*), R>) -> R + Send + Sync + 'static,
        {
            fn trampoline() -> *mut u8 {
                $trampoline::<F, $($t,)* R> as *mut u8
            }
        }

        #[allow(clippy::too_many_arguments, non_snake_case)]
        extern "C" fn $trampoline<F, $($t,)* R>($($v: $t,)*) -> R
        where
            $($t: ClrAbi,)*
            R: ClrAbi,
            F: Fn($($t,)* Original<($($t,)*), R>) -> R + Send + Sync + 'static,
        {
            // Must be read first: the hook leaves the original call stub here.
            let code = hooking::original_function_ptr().map_or(0, |p| p.as_ptr() as usize);
            // Reached from managed code with no GC transition: binding calls in
            // the callback must call managed code directly.
            let _cooperative = unsafe { crate::gc_mode::CooperativeScope::enter() };
            match callback::<F>(code) {
                Some(callback) => {
                    let hooked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        callback($($v,)* Original { code, _marker: PhantomData })
                    }));
                    match hooked {
                        Ok(result) => result,
                        // Unwinding into the managed caller is undefined: log
                        // and fall back to the original method instead.
                        Err(_) => {
                            tracing::error!(
                                "hao-runtime: hook callback for {code:#x} panicked; running the original"
                            );
                            unsafe { ($($v,)*).call::<R>(code) }
                        }
                    }
                }
                // The hook fired before its callback registered: run the original
                // rather than take down the whole process.
                None if code != 0 => unsafe {
                    ($($v,)*).call::<R>(code)
                },
                None => {
                    tracing::error!("hao-runtime: no callback or original for hook {code:#x}");
                    std::process::abort()
                }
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

impl Runtime {
    /// Resolves `type_name::method` in `assembly` to its JIT-compiled native
    /// body (via [`method_pointer`](Self::method_pointer), which JIT-compiles the
    /// method, then following the precode) and inline-hooks it with `callback`.
    ///
    /// The callback receives the method's arguments — the instance first, as a
    /// [`ClrObject`](crate::ClrObject), for instance methods — and an
    /// [`Original`] for calling the original code. `method` must be a unique name
    /// on the type (no overloads); its argument and return types must match the
    /// closure, as with a transmuted [`method_pointer`](Self::method_pointer).
    ///
    /// ```no_run
    /// # use hao_runtime::{Runtime, hook::Original};
    /// # fn f(runtime: &Runtime) -> hao_runtime::Result<()> {
    /// let _hook = runtime.hook_method(
    ///     "Game", "Game.Player", "TakeDamage",
    ///     |health: i32, amount: i32, original: Original<_, i32>| {
    ///         original.call((health, amount / 4))
    ///     },
    /// )?;
    /// # Ok(()) }
    /// ```
    pub fn hook_method<Args, R, F>(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        callback: F,
    ) -> Result<MethodHook>
    where
        R: ClrAbi,
        F: HookCallback<Args, R>,
    {
        let code = self.resolve_hook_target(assembly, type_name, method)?;
        let mut hook = unsafe { hooking::Hook::create(code as *mut u8, F::trampoline()) }
            .map_err(|e| Error::Other(format!("creating hook for {type_name}::{method}: {e:?}")))?;
        register(
            hook.data.original_fn_call_stub_data.as_ptr() as usize,
            callback,
        );
        unsafe { hook.apply_hook() }
            .map_err(|e| Error::Other(format!("applying hook for {type_name}::{method}: {e:?}")))?;
        tracing::debug!("hooked {type_name}::{method} at {code:#x}");
        Ok(MethodHook(hook))
    }

    /// Like [`hook_method`](Self::hook_method) but installs a hand-written
    /// `extern "C"` detour. Inside it, [`hooking::original_function_ptr`] gives
    /// the pointer to the original code. The detour runs in cooperative GC
    /// mode; mark it with [`CooperativeScope::enter`](crate::gc_mode::CooperativeScope::enter)
    /// before making binding calls.
    ///
    /// # Safety
    /// `detour` must be an `extern "C"` function with exactly the method's
    /// signature (the instance first, as a pointer, for instance methods).
    pub unsafe fn hook_method_raw(
        &self,
        assembly: &str,
        type_name: &str,
        method: &str,
        detour: *mut u8,
    ) -> Result<MethodHook> {
        let code = self.resolve_hook_target(assembly, type_name, method)?;
        let mut hook = unsafe { hooking::Hook::create(code as *mut u8, detour) }
            .map_err(|e| Error::Other(format!("creating hook for {type_name}::{method}: {e:?}")))?;
        unsafe { hook.apply_hook() }
            .map_err(|e| Error::Other(format!("applying hook for {type_name}::{method}: {e:?}")))?;
        tracing::debug!("hooked (raw) {type_name}::{method} at {code:#x}");
        Ok(MethodHook(hook))
    }

    /// Resolves and JIT-compiles `type_name::method`, then follows the precode to
    /// the method's current native body — the address to hook.
    fn resolve_hook_target(&self, assembly: &str, type_name: &str, method: &str) -> Result<usize> {
        let entry = self.method_pointer(assembly, type_name, method)? as usize;
        Ok(unsafe { jit::resolve_jit_body(entry) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn stub_a() -> i32 {
        1
    }
    extern "C" fn stub_b() -> i32 {
        2
    }

    // The registry keys callbacks by their hook's original-call-stub address and
    // downcasts to the concrete closure type, so distinct hooks don't collide.
    #[test]
    fn callback_registry_keys_by_stub_address() {
        let a = stub_a as *const () as usize;
        let b = stub_b as *const () as usize;
        register(a, 10usize);
        register(b, 20usize);
        assert_eq!(callback::<usize>(a), Some(&10));
        assert_eq!(callback::<usize>(b), Some(&20));
        assert_eq!(callback::<usize>(0xdead), None);
        // A wrong concrete type doesn't match even at the right address.
        assert_eq!(callback::<i64>(a), None);
    }
}
