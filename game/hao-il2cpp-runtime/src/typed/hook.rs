//! Typed hook closures and argument tuples, one implementation per arity.

use std::{ffi::c_void, marker::PhantomData, ptr::NonNull};

use super::{Il2CppValue, TypeInfo};
use crate::{Error, MethodInfo, Result};

/// Calls the original code of a hooked method.
pub struct Original<Args, R> {
    code: *const c_void,
    method: MethodInfo,
    _marker: PhantomData<fn(Args) -> R>,
}

/// How a Rust type is checked against a managed parameter or return type.
#[derive(Clone, Copy)]
pub struct ValueCheck {
    /// [`Il2CppValue::matches`] of the Rust type.
    pub matches: fn(TypeInfo) -> bool,
    /// The Rust type's name, for error messages.
    pub name: &'static str,
    /// Whether the Rust type is an object pointer, so it can be the instance (`this`).
    pub reference: bool,
}

impl ValueCheck {
    /// The check for the Rust type `T`.
    pub fn of<T: Il2CppValue>() -> Self {
        Self {
            matches: T::matches,
            name: T::describe(),
            reference: T::is_reference(),
        }
    }
}

/// The Rust types of a hook or call, checked against the method before use.
pub struct Signature {
    /// One check per argument, the instance (`this`) first for instance methods.
    pub parameters: Vec<ValueCheck>,
    /// The check for the return type.
    pub ret: ValueCheck,
}

impl<Args: MethodArgs, R: Il2CppValue> Original<Args, R> {
    /// Calls the original code with `args`, a tuple like the callback's arguments.
    pub fn call(&self, args: Args) -> R {
        unsafe { args.invoke(self.code, self.method) }
    }
}

/// A closure usable as a hook for a method with parameters `Args` returning `R`.
/// Implemented for `Fn(args..., Original<(args...), R>) -> R`.
pub trait HookCallback<Args, R>: Send + Sync + 'static {
    #[doc(hidden)]
    fn trampoline() -> *mut u8;
    #[doc(hidden)]
    fn signature() -> Signature;
}

/// Argument tuples for [`Method::call`](crate::Method::call).
pub trait MethodArgs {
    #[doc(hidden)]
    fn parameters() -> Vec<ValueCheck>;
    #[doc(hidden)]
    unsafe fn invoke<R: Il2CppValue>(self, code: *const c_void, method: MethodInfo) -> R;
}

/// `address` as a hook target or destination; a null address is an error.
pub(crate) fn code_address<T>(address: *const T) -> Result<std::ptr::NonNull<c_void>> {
    std::ptr::NonNull::new(address.cast_mut().cast())
        .ok_or_else(|| Error::Hook(hooking::error::HookingError::InvalidTarget(0)))
}

/// Makes and applies a hook on `code` whose context word points at `state`,
/// which the hook's detour reads back with [`hook_state`].
///
/// `state` is leaked once the hook is in place, as calls may be running the
/// detour at any time from then on; when the hook can't be made, it is
/// dropped.
///
/// # Safety
/// `make` must give a hook on `code` whose detour only ever takes the context
/// word for a `State`.
pub(super) unsafe fn install_with_state<State: Send + Sync + 'static>(
    code: NonNull<c_void>,
    state: State,
    make: impl FnOnce(
        hooking::HookBuilder<'static, 'static>,
    ) -> hooking::Result<hooking::TrampolineHook<'static>>,
) -> Result<(hooking::TrampolineHook<'static>, &'static State)> {
    let state = Box::into_raw(Box::new(state));
    // Patched in place: the game's code stays mapped from its file.
    let builder = hooking::HookBuilder::at(code)
        .context(state as usize)
        .with_writer(hooking::HookWriter::in_place());
    let applied = make(builder).and_then(|mut hook| unsafe { hook.apply_hook() }.map(|()| hook));
    match applied {
        // SAFETY: just allocated, and never freed from here on.
        Ok(hook) => Ok((hook, unsafe { &*state })),
        Err(error) => {
            // SAFETY: no call can reach a hook that was never applied.
            drop(unsafe { Box::from_raw(state) });
            Err(Error::Hook(error))
        }
    }
}

/// The state [`install_with_state`] gave the hook whose original function is
/// `original`.
///
/// # Safety
/// `original` is the original function of a hook made by
/// [`install_with_state`] with a `State`.
pub(super) unsafe fn hook_state<State>(original: NonNull<c_void>) -> &'static State {
    unsafe { &*(hooking::hook_context(original) as *const State) }
}

/// Ends the process when a Rust panic unwinds out of a hook callback: the
/// frames above it are the game's, which a panic must not unwind into.
///
/// A managed exception thrown by the original method is not a Rust panic, and
/// unwinds through the hook to the game's own handler untouched.
pub(super) struct AbortOnPanic {
    already_panicking: bool,
}

impl AbortOnPanic {
    pub(super) fn new() -> Self {
        Self {
            already_panicking: std::thread::panicking(),
        }
    }
}

impl Drop for AbortOnPanic {
    fn drop(&mut self) {
        if !self.already_panicking && std::thread::panicking() {
            tracing::error!("a hook callback panicked; ending the process");
            eprintln!("hao-il2cpp-runtime: a hook callback panicked; ending the process");
            std::process::abort();
        }
    }
}

macro_rules! arity {
    ($trampoline:ident; $($t:ident $v:ident),*) => {
        impl<F, $($t: Il2CppValue,)* R: Il2CppValue> HookCallback<($($t,)*), R> for F
        where
            F: Fn($($t,)* Original<($($t,)*), R>) -> R + Send + Sync + 'static,
        {
            fn trampoline() -> *mut u8 {
                $trampoline::<F, $($t,)* R> as *mut u8
            }

            fn signature() -> Signature {
                Signature {
                    parameters: vec![$(ValueCheck::of::<$t>(),)*],
                    ret: ValueCheck::of::<R>(),
                }
            }
        }

        #[allow(clippy::too_many_arguments)]
        extern "C-unwind" fn $trampoline<F, $($t,)* R>($($v: $t,)* method: MethodInfo) -> R
        where
            F: Fn($($t,)* Original<($($t,)*), R>) -> R + Send + Sync + 'static,
        {
            // Must come first: the hook passes the original code in registers.
            let Some(original) = hooking::original_function_ptr() else {
                tracing::error!("hao-il2cpp-runtime: a hook trampoline was called directly");
                std::process::abort()
            };
            let _guard = AbortOnPanic::new();
            // SAFETY: `Method::hook` made the hook, with an `F` as its state.
            let callback = unsafe { hook_state::<F>(original) };
            callback($($v,)* Original { code: original.as_ptr(), method, _marker: PhantomData })
        }

        impl<$($t: Il2CppValue,)*> MethodArgs for ($($t,)*) {
            fn parameters() -> Vec<ValueCheck> {
                vec![$(ValueCheck::of::<$t>(),)*]
            }

            #[allow(clippy::unused_unit)]
            unsafe fn invoke<R: Il2CppValue>(self, code: *const c_void, method: MethodInfo) -> R {
                let ($($v,)*) = self;
                let f: extern "C-unwind" fn($($t,)* MethodInfo) -> R = unsafe { std::mem::transmute(code) };
                f($($v,)* method)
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
arity!(trampoline7; A a, B b, C c, D d, E e, G g, H h);
arity!(trampoline8; A a, B b, C c, D d, E e, G g, H h, I i);
