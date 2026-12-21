//! Typed, marshalling calls into managed methods.
//!
//! [`Runtime::call`](crate::Runtime::call) wraps a native method pointer (from
//! [`Runtime::method_pointer`](crate::Runtime::method_pointer) and friends) in a
//! typed, ABI-correct call: the argument tuple and the return type are ordinary
//! Rust types dispatched through a correctly typed `extern "C"` function, so
//! integers, floats, bools and pointers land in the right registers.
//!
//! This is the typed counterpart to the raw
//! [`Runtime::invoke`](crate::Runtime::invoke), which packs every argument into
//! six integer slots and so cannot pass floating-point arguments at all, but
//! picks a GC-safe way in from the calling thread's mode (see
//! [`gc_mode`](crate::gc_mode)). A typed call always calls the pointer directly,
//! which is only safe on a thread already in cooperative mode (inside a raw
//! detour) or for methods that neither allocate nor reach a GC safepoint. A
//! [`hook_method`](crate::Runtime::hook_method) callback is not in cooperative
//! mode: call back through a [`Binding`](crate::Binding) there.
//!
//! Marshalled argument/return types: every integer width, `f32`/`f64`, `bool`,
//! raw pointers, and [`ClrObject`] (a managed object reference held by address).
//! Managed strings are made with
//! [`Runtime::new_managed_string`](crate::Runtime::new_managed_string) and read
//! back with [`Runtime::read_managed_string`](crate::Runtime::read_managed_string),
//! and travel through a typed call as a [`ClrObject`]. Marshalling of arbitrary
//! value-type structs, and of `ref`/`out` parameters beyond a raw pointer, is not
//! handled — build those arguments by hand and pass them as pointers.

use std::ffi::c_void;

/// A managed object reference carried by its raw address, so it can be passed to
/// and returned from a typed [`call`](crate::Runtime::call) as a single machine
/// word — exactly how the managed calling convention passes a reference-type
/// argument.
///
/// The address is a bare GC pointer, not a pinned handle: it is only valid until
/// the next managed allocation or garbage collection may move the object, the
/// same raw-pointer contract as
/// [`Runtime::enumerate`](crate::Runtime::enumerate). Use it promptly.
///
/// Safe APIs read the object a `ClrObject` names (e.g.
/// [`Runtime::read_managed_string`](crate::Runtime::read_managed_string)), so
/// one is only made from an arbitrary address through the `unsafe`
/// [`from_addr`](Self::from_addr); managed calls and
/// [`Runtime::new_managed_string`](crate::Runtime::new_managed_string) hand out
/// real ones.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClrObject(pub(crate) usize);

impl ClrObject {
    /// The null reference.
    pub const NULL: ClrObject = ClrObject(0);

    /// The object reference at `addr`.
    ///
    /// # Safety
    /// `addr` must be 0 or the address of a live managed object of the type the
    /// reference is used as, and stay so (unmoved by the GC) while it is used.
    pub const unsafe fn from_addr(addr: usize) -> Self {
        ClrObject(addr)
    }

    /// Whether this is the null reference.
    pub fn is_null(self) -> bool {
        self.0 == 0
    }

    /// The raw object address.
    pub fn addr(self) -> usize {
        self.0
    }
}

/// Which kind of managed value a [`ClrAbi`] type stands for. With the type's
/// size, this is what [`hook_method`](crate::Runtime::hook_method) compares with
/// the hooked method's real signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum ClrKind {
    /// An integer, `bool`, `char`, enum or pointer. A pointer-sized one also
    /// stands for an object or a `ref` by its address.
    Integer,
    /// A `float` or `double`.
    Float,
    /// An object reference ([`ClrObject`]).
    Object,
    /// No value: the `void` return type.
    Void,
}

/// A [`ClrAbi`] type's kind and size, as a value.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClrValue {
    pub(crate) kind: ClrKind,
    pub(crate) size: usize,
}

impl ClrValue {
    pub(crate) const fn of<T: ClrAbi>() -> Self {
        Self {
            kind: T::KIND,
            size: size_of::<T>(),
        }
    }
}

impl std::fmt::Display for ClrValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            ClrKind::Integer => write!(f, "a {}-byte integer", self.size),
            ClrKind::Float => write!(f, "a {}-byte float", self.size),
            ClrKind::Object => f.write_str("an object"),
            ClrKind::Void => f.write_str("nothing"),
        }
    }
}

/// A Rust type that is passed to or returned from managed code with the same
/// register representation as the matching managed type, so it can be an argument
/// or the return type of a typed [`call`](crate::Runtime::call).
///
/// # Safety
/// Implementors must have the exact size and register class (integer vs.
/// floating-point vs. pointer) of the managed type they stand in for, so that a
/// transmuted `extern "C"` function pointer passes them correctly, and be at
/// most 8 bytes. [`KIND`](Self::KIND) must name that class.
///
/// ```
/// use hao_runtime::{ClrAbi, ClrKind};
///
/// /// `enum Suit : int`, kept as the number managed code uses.
/// #[repr(transparent)]
/// #[derive(Clone, Copy)]
/// struct Suit(i32);
///
/// unsafe impl ClrAbi for Suit {
///     const KIND: ClrKind = ClrKind::Integer;
/// }
/// ```
pub unsafe trait ClrAbi: Copy {
    /// The kind of managed value this type stands for.
    const KIND: ClrKind;
}

macro_rules! clr_abi {
    ($($kind:ident: $($t:ty),*;)*) => {$($(
        unsafe impl ClrAbi for $t {
            const KIND: ClrKind = ClrKind::$kind;
        }
    )*)*};
}

clr_abi! {
    Void: ();
    Integer: bool, i8, u8, i16, u16, i32, u32, i64, u64, isize, usize,
        *const c_void, *mut c_void;
    Float: f32, f64;
    Object: ClrObject;
}

/// A tuple of [`ClrAbi`] arguments for a typed [`call`](crate::Runtime::call).
///
/// Implemented for tuples of arity 0 through 6, matching the managed calling
/// convention's register arguments on x86-64.
pub trait CallArgs {
    /// Calls the managed method at `code` with `self`, interpreting the return
    /// value as `R`.
    ///
    /// # Safety
    /// `code` must be a native-callable pointer to a managed method whose
    /// parameter and return types pass exactly like `Self`'s elements and `R`.
    unsafe fn call<R: ClrAbi>(self, code: usize) -> R;

    /// The kind and size of each argument.
    #[doc(hidden)]
    fn values() -> Vec<ClrValue>;

    /// Each argument in the low bytes of its own 8-byte slot.
    #[doc(hidden)]
    fn slots(self) -> [u64; 6];
}

/// `value` in the low bytes of an otherwise zero 8-byte slot.
fn slot<T: ClrAbi>(value: T) -> u64 {
    const { assert!(size_of::<T>() <= 8, "a ClrAbi type is at most 8 bytes") };
    let mut slot = 0u64;
    // SAFETY: the value fits the slot, which any bytes are valid for.
    unsafe { (&raw mut slot).cast::<T>().write_unaligned(value) };
    slot
}

macro_rules! call_args {
    ($($t:ident $v:ident),*) => {
        impl<$($t: ClrAbi,)*> CallArgs for ($($t,)*) {
            #[allow(clippy::unused_unit, non_snake_case)]
            unsafe fn call<R: ClrAbi>(self, code: usize) -> R {
                let ($($v,)*) = self;
                let f: extern "C" fn($($t,)*) -> R =
                    unsafe { std::mem::transmute::<usize, extern "C" fn($($t,)*) -> R>(code) };
                f($($v,)*)
            }

            fn values() -> Vec<ClrValue> {
                vec![$(ClrValue::of::<$t>(),)*]
            }

            #[allow(unused_mut, unused_assignments, unused_variables, non_snake_case)]
            fn slots(self) -> [u64; 6] {
                let ($($v,)*) = self;
                let mut slots = [0; 6];
                let mut next = slots.iter_mut();
                $(*next.next().expect("at most six arguments") = slot($v);)*
                slots
            }
        }
    };
}

call_args!();
call_args!(A a);
call_args!(A a, B b);
call_args!(A a, B b, C c);
call_args!(A a, B b, C c, D d);
call_args!(A a, B b, C c, D d, E e);
call_args!(A a, B b, C c, D d, E e, G g);

#[cfg(test)]
mod tests {
    use super::*;

    // A plain `extern "C"` function stands in for a JIT'd managed method: the
    // typed dispatch has to route integers, floats and pointers to the right
    // registers, which a wrong-ABI transmute would scramble.
    extern "C" fn mix(a: i32, b: f64, c: f32) -> f64 {
        a as f64 + b + c as f64
    }

    extern "C" fn identity_obj(o: ClrObject) -> ClrObject {
        o
    }

    extern "C" fn no_args() -> i32 {
        7
    }

    #[test]
    fn dispatches_mixed_integer_and_float_arguments() {
        let r: f64 = unsafe { (2i32, 3.5f64, 1.25f32).call(mix as *const () as usize) };
        assert_eq!(r, 6.75);
    }

    #[test]
    fn round_trips_an_object_reference() {
        let r: ClrObject =
            unsafe { (ClrObject::from_addr(0xABCD),).call(identity_obj as *const () as usize) };
        assert_eq!(r.addr(), 0xABCD);
    }

    #[test]
    fn arguments_fill_one_slot_each() {
        assert_eq!(
            (-1i32, 1.5f64, true).slots(),
            [0xFFFF_FFFF, 1.5f64.to_bits(), 1, 0, 0, 0]
        );
        assert_eq!(
            <(ClrObject, f32)>::values(),
            [ClrValue::of::<ClrObject>(), ClrValue::of::<f32>()]
        );
    }

    #[test]
    fn calls_a_zero_argument_method() {
        let r: i32 = unsafe { ().call(no_args as *const () as usize) };
        assert_eq!(r, 7);
    }
}
