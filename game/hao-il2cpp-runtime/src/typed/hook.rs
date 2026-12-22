//! Typed hook closures and argument tuples, one implementation per arity.

use std::{any::Any, ffi::c_void, marker::PhantomData};

use super::{Il2CppValue, TypeInfo};
use crate::{hook_registry::HookRegistry, Error, MethodInfo, Result};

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

/// Hook closures by the address of their hook's original-function stub.
static CALLBACKS: HookRegistry = HookRegistry::new();

pub(super) fn register<F: Any + Send + Sync>(stub: usize, callback: F) {
    CALLBACKS.register(stub, Box::leak(Box::new(callback)));
}

pub(super) fn callback<F: Any>(stub: usize) -> Option<&'static F> {
    CALLBACKS.get(stub)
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
            let code = hooking::original_function_ptr().map_or(std::ptr::null_mut(), |p| p.as_ptr());
            match callback::<F>(code as usize) {
                Some(callback) => callback($($v,)* Original { code, method, _marker: PhantomData }),
                // The hook fired before its callback was registered: call the
                // original rather than aborting the whole game process.
                None if !code.is_null() => {
                    let original: extern "C-unwind" fn($($t,)* MethodInfo) -> R =
                        unsafe { std::mem::transmute(code) };
                    original($($v,)* method)
                }
                None => {
                    tracing::error!(
                        "hao-il2cpp-runtime: no callback or original for hook {:#x}",
                        code as usize
                    );
                    std::process::abort()
                }
            }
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
