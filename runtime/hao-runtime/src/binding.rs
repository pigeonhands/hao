//! Managed method bindings resolved at runtime by type, name and parameter
//! count, then called with the right ABI.
//!
//! A [`Binding`] names a managed method by its declaring type's assembly and
//! full name, the method name, and the parameter count (used to pick an
//! overload). It resolves lazily on first use — through
//! [`Runtime::find_method_from_loaded`](crate::Runtime::find_method_from_loaded),
//! which works for both CoreCLR and Mono — and caches the native entry point in
//! a thread-safe [`OnceLock`] for the process lifetime. There is **no**
//! build-time dependency on any game assembly.
//!
//! This is engine-neutral: higher-level crates (`hao-godot`, `hao-mono-unity`)
//! declare their own `bindings!` macro that fills `assembly`/`type_name` from a
//! `hao::TypeRegistry` / `hao::MethodRegistry` variant, and wrap each
//! [`Binding`] in a typed helper.
//!
//! # Calling
//!
//! Pick the call that matches the method's managed signature:
//!
//! - [`call0`](Binding::call0)…[`call5`](Binding::call5) pass and return
//!   integers, `bool`s, enums and object references, all of which use integer
//!   registers. [`call_n`](Binding::call_n) takes a slice (for more than five
//!   arguments, or an arity known only at runtime), and
//!   [`call_as`](Binding::call_as) also converts the integer return register to
//!   a typed scalar (`i64`, `bool`, a raw pointer, …); [`call_ptr`](Binding::call_ptr)
//!   is the pointer-returning special case.
//! - [`call_f32`](Binding::call_f32), [`call_f64`](Binding::call_f64),
//!   [`call_vector2`](Binding::call_vector2),
//!   [`call_vector3`](Binding::call_vector3) and the `call_with_*` calls
//!   handle `float`, `double`, `Vector2` and `Vector3`, which travel in
//!   vector registers. Using an integer call for these reads or passes the
//!   wrong register.
//!
//! For any other shape, transmute [`resolve`](Binding::resolve)'s address to
//! an `extern "C" fn` with the real Rust types (and call
//! [`Runtime::attach_thread`] first on a thread Mono didn't start).
//!
//! Every `call*` attaches the calling thread to the runtime before calling
//! (once per thread on Mono; nothing on CoreCLR).

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::math::{Vector2, Vector3};
use crate::{InvokeArg, MethodHandle, Result, Runtime};

/// One managed method, found by type, name and parameter count the first time
/// it is called and cached after that. Declare these with a `bindings!` macro.
///
/// The `call*` methods are safe to call because constructing a binding is not:
/// [`new`](Self::new) (and the overload-narrowing
/// [`with_first_param`](Self::with_first_param)/[`with_params`](Self::with_params))
/// carry the promise that the named method has the signature its calls use.
/// The fields are private so a binding can't be retargeted afterwards.
pub struct Binding {
    assembly: &'static str,
    type_name: &'static str,
    method: &'static str,
    param_count: i32,
    first_param: Option<&'static str>,
    params: Option<&'static [&'static str]>,
    cache: OnceLock<usize>,
    // The resolved method itself, for the reflective `invoke` path; separate
    // from `cache` (the native code pointer) since each is resolved on demand.
    method_cache: OnceLock<usize>,
}

impl Binding {
    /// A binding that isn't resolved yet; usable in a `static`. Prefer a
    /// `bindings!` macro, which fills `assembly` and `type_name` from a
    /// `hao::TypeRegistry` type.
    ///
    /// `assembly` is the declaring type's assembly (e.g. `"GodotSharp"`),
    /// `type_name` its full name (e.g. `"Godot.Node2D"`), `method` the method
    /// name (property accessors are `get_X`/`set_X`), and `param_count` the
    /// number of parameters, not counting `this` and including optional ones.
    ///
    /// # Safety
    /// Every overload the binding can resolve to (see
    /// [`with_first_param`](Self::with_first_param)/[`with_params`](Self::with_params))
    /// must have the signature its `call*` calls assume — argument and return
    /// kinds, and `this` first for an instance method — and the arguments
    /// passed to those calls (object addresses included) must be valid for it.
    pub const unsafe fn new(
        assembly: &'static str,
        type_name: &'static str,
        method: &'static str,
        param_count: i32,
    ) -> Self {
        Self {
            assembly,
            type_name,
            method,
            param_count,
            first_param: None,
            params: None,
            cache: OnceLock::new(),
            method_cache: OnceLock::new(),
        }
    }

    /// A binding that also requires the first parameter's type (a full name
    /// such as `"System.String"`), to pick between overloads with the same
    /// parameter count.
    ///
    /// # Safety
    /// As for [`new`](Self::new), for the overload this selects.
    pub const unsafe fn with_first_param(mut self, first_param: &'static str) -> Self {
        self.first_param = Some(first_param);
        self
    }

    /// A binding that requires the full parameter list, by type full name
    /// (e.g. `&["UnityEngine.Texture", "UnityEngine.RenderTexture"]`), to pick
    /// between overloads that differ in any parameter. `param_count` must equal
    /// `params.len()`. Mono only past the first parameter (see
    /// [`Runtime::find_method_from_loaded_sig`]).
    ///
    /// # Safety
    /// As for [`new`](Self::new), for the overload this selects.
    pub const unsafe fn with_params(mut self, params: &'static [&'static str]) -> Self {
        self.params = Some(params);
        self
    }

    /// The assembly the declaring type lives in, e.g. `"GodotSharp"` or
    /// `"UnityEngine.CoreModule"`.
    pub fn assembly(&self) -> &'static str {
        self.assembly
    }

    /// Full name of the declaring managed type, e.g. `"Godot.Node2D"`.
    pub fn type_name(&self) -> &'static str {
        self.type_name
    }

    /// The method name; property accessors are `get_X`/`set_X`.
    pub fn method_name(&self) -> &'static str {
        self.method
    }

    /// The number of parameters, not counting `this`; picks the overload.
    pub fn param_count(&self) -> i32 {
        self.param_count
    }

    /// The first parameter's type full name, if the overload is picked by it.
    pub fn first_param(&self) -> Option<&'static str> {
        self.first_param
    }

    /// Every parameter's type full name, if the overload is picked by them.
    pub fn params(&self) -> Option<&'static [&'static str]> {
        self.params
    }

    /// The method's native entry point, looked up in the loaded assembly on the
    /// first call and cached after that. Fails if the method isn't found.
    pub fn resolve(&self, rt: &Runtime) -> Result<usize> {
        if let Some(&ptr) = self.cache.get() {
            return Ok(ptr);
        }
        tracing::info!(
            "Binding::resolve: {}::{} ({})",
            self.type_name,
            self.method,
            self.param_count
        );
        let ptr = match (self.params, self.first_param) {
            (Some(params), _) => {
                rt.find_method_from_loaded_sig(self.assembly, self.type_name, self.method, params)
            }
            (None, Some(first)) => rt.find_method_from_loaded_typed(
                self.assembly,
                self.type_name,
                self.method,
                self.param_count,
                first,
            ),
            (None, None) => rt.find_method_from_loaded(
                self.assembly,
                self.type_name,
                self.method,
                self.param_count,
            ),
        }
        .map(|p| p as usize)?;
        tracing::info!(
            "Binding::resolve: {}::{} -> 0x{:x}",
            self.type_name,
            self.method,
            ptr
        );
        let _ = self.cache.set(ptr);
        Ok(ptr)
    }

    /// The native entry point to call on this thread: attaches the thread to
    /// the runtime first (needed on Mono for threads it didn't start, a no-op
    /// on CoreCLR), then [`resolve`](Self::resolve)s.
    fn entry(&self, rt: &Runtime) -> Result<usize> {
        rt.attach_thread();
        self.resolve(rt)
    }

    /// The method as a [`MethodHandle`] for the reflective invoke path, looked
    /// up on the first call and cached after that. Overload selection follows
    /// the same `param_count` / `first_param` / `params` rules as
    /// [`resolve`](Self::resolve). Mono only.
    pub fn method(&self, rt: &Runtime) -> Result<MethodHandle> {
        if let Some(&m) = self.method_cache.get() {
            return Ok(MethodHandle(m));
        }
        let leading: &[&str] = match (self.params, &self.first_param) {
            (Some(params), _) => params,
            (None, Some(first)) => std::slice::from_ref(first),
            (None, None) => &[],
        };
        let handle = rt.method_handle(
            self.assembly,
            self.type_name,
            self.method,
            self.param_count,
            leading,
        )?;
        let _ = self.method_cache.set(handle.0);
        Ok(handle)
    }

    /// Call the method through the runtime's reflective invoke
    /// ([`Runtime::invoke_method`]) on `this` (0 for a static method). Use this
    /// over the `call*` family when an argument or the return is a struct
    /// (`Rect`), the method is shared generic code, or a managed exception must
    /// not crash the process. Returns the result's address (value types boxed,
    /// see [`Runtime::unbox`]); 0 for `void`/`null`. Mono only.
    pub fn invoke(&self, rt: &Runtime, this: usize, args: &[InvokeArg<'_>]) -> Result<usize> {
        rt.invoke_method(self.method(rt)?, this, args)
    }

    /// Call a method with no arguments (a static method) and return the raw
    /// integer return register.
    pub fn call0(&self, rt: &Runtime) -> Result<u64> {
        let ptr = self.entry(rt)?;
        Ok(unsafe { crate::jit::call_native(ptr, &[]) }?)
    }

    /// Call with one argument, usually `this` for an instance method, and
    /// return the raw integer return register.
    pub fn call1(&self, rt: &Runtime, a: u64) -> Result<u64> {
        let ptr = self.entry(rt)?;
        Ok(unsafe { crate::jit::call_native(ptr, &[a]) }?)
    }

    /// Call with two arguments, usually `this` and one parameter.
    pub fn call2(&self, rt: &Runtime, a: u64, b: u64) -> Result<u64> {
        let ptr = self.entry(rt)?;
        Ok(unsafe { crate::jit::call_native(ptr, &[a, b]) }?)
    }

    /// Call with three arguments, usually `this` and two parameters.
    pub fn call3(&self, rt: &Runtime, a: u64, b: u64, c: u64) -> Result<u64> {
        let ptr = self.entry(rt)?;
        Ok(unsafe { crate::jit::call_native(ptr, &[a, b, c]) }?)
    }

    /// Call with four arguments (`this` and three parameters, usually).
    pub fn call4(&self, rt: &Runtime, a: u64, b: u64, c: u64, d: u64) -> Result<u64> {
        self.call_as(rt, &[a, b, c, d])
    }

    /// Call with five arguments (`this` and four parameters, usually).
    pub fn call5(&self, rt: &Runtime, a: u64, b: u64, c: u64, d: u64, e: u64) -> Result<u64> {
        self.call_as(rt, &[a, b, c, d, e])
    }

    /// Call with a slice of up to six integer/pointer arguments, returning the
    /// raw integer register. The slice-based generalization of
    /// [`call0`](Self::call0)…[`call5`](Self::call5) for methods whose arity is
    /// known only at runtime (and the way to pass more than five arguments).
    pub fn call_n(&self, rt: &Runtime, args: &[u64]) -> Result<u64> {
        self.call_as(rt, args)
    }

    /// Call with a slice of up to six integer/pointer arguments and convert the
    /// integer return register to any [`FromReturnRegister`] type — a sized
    /// integer, `bool`, `()` or a raw pointer. This is the typed-return
    /// generalization of [`call0`](Self::call0)…[`call5`](Self::call5),
    /// [`call_n`](Self::call_n) and [`call_ptr`](Self::call_ptr); e.g.
    /// `b.call_as::<i64>(rt, &[this])` or `b.call_as::<bool>(rt, &[this])`.
    ///
    /// For a `float`/`double`/`Vector*` return use the `call_f32`/`call_f64`/
    /// `call_vector*` calls instead — those travel in vector registers.
    pub fn call_as<R: FromReturnRegister>(&self, rt: &Runtime, args: &[u64]) -> Result<R> {
        let ptr = self.entry(rt)?;
        Ok(R::from_return_register(unsafe {
            crate::jit::call_native(ptr, args)
        }?))
    }

    /// Call with up to six integer/pointer arguments and return the result as
    /// a pointer, for methods returning a managed object.
    pub fn call_ptr(&self, rt: &Runtime, args: &[u64]) -> Result<*const c_void> {
        self.call_as(rt, args)
    }

    /// Call the method and read a 4×f32 struct return (e.g. Rect2, Vector4)
    /// from xmm0+xmm1, as x86-64 SysV returns it. Not correct on Windows,
    /// where a 16-byte struct comes back through a hidden buffer.
    pub fn call_f32x4(&self, rt: &Runtime, args: &[u64]) -> Result<[f32; 4]> {
        let ptr = self.entry(rt)?;
        Ok(unsafe { crate::jit::call_native_f32x4(ptr, args) }?)
    }

    // --- float / double / Vector2 / Vector3 calls -------------------------
    //
    // `call1` and friends pass every argument in an integer register and read
    // the result from `rax`, which is only right for integers, bools, enums and
    // object references. Floats and small all-float structs travel in vector
    // registers instead, so these calls go through a function pointer typed with
    // the real Rust types and let the compiler place them.

    /// Call an instance method that takes no parameters and returns a
    /// `float` (`f32`), such as `Node2D.get_Rotation`.
    pub fn call_f32(&self, rt: &Runtime, instance: u64) -> Result<f32> {
        let ptr = self.entry(rt)?;
        Ok(unsafe { get_f32(ptr, instance) })
    }

    /// Call a method whose arguments are all integers or pointers (up to
    /// three, including `this`) and that returns a `double` (`f64`), such as
    /// `Timer.get_TimeLeft` or the static `Performance.GetMonitor`.
    pub fn call_f64(&self, rt: &Runtime, args: &[u64]) -> Result<f64> {
        let ptr = self.entry(rt)?;
        Ok(unsafe { crate::jit::call_native_float(ptr, args) }?)
    }

    /// Call an instance method that takes no parameters and returns a
    /// `Vector2`, such as `Node2D.get_Position`.
    pub fn call_vector2(&self, rt: &Runtime, instance: u64) -> Result<Vector2> {
        let ptr = self.entry(rt)?;
        Ok(unsafe { get_vector2(ptr, instance) })
    }

    /// Call an instance method that takes no parameters and returns a
    /// `Vector3`, such as `Node3D.get_Position` or `Transform.get_position`.
    pub fn call_vector3(&self, rt: &Runtime, instance: u64) -> Result<Vector3> {
        let ptr = self.entry(rt)?;
        Ok(unsafe { get_vector3(ptr, instance) })
    }

    /// Call an instance method that takes one `float` (`f32`) and returns
    /// nothing, such as `Node2D.set_Rotation`.
    pub fn call_with_f32(&self, rt: &Runtime, instance: u64, value: f32) -> Result<()> {
        let ptr = self.entry(rt)?;
        unsafe { with_f32(ptr, instance, value) };
        Ok(())
    }

    /// Call an instance method that takes one `double` (`f64`) and returns
    /// nothing, such as `Timer.set_WaitTime`.
    pub fn call_with_f64(&self, rt: &Runtime, instance: u64, value: f64) -> Result<()> {
        let ptr = self.entry(rt)?;
        unsafe { with_f64(ptr, instance, value) };
        Ok(())
    }

    /// Call an instance method that takes one `Vector2` and returns nothing,
    /// such as `Node2D.set_Position`.
    pub fn call_with_vector2(&self, rt: &Runtime, instance: u64, value: Vector2) -> Result<()> {
        let ptr = self.entry(rt)?;
        unsafe { with_vector2(ptr, instance, value) };
        Ok(())
    }

    /// Call an instance method that takes one `Vector3` and returns nothing,
    /// such as `Node3D.set_Position` or `Transform.set_position`.
    pub fn call_with_vector3(&self, rt: &Runtime, instance: u64, value: Vector3) -> Result<()> {
        let ptr = self.entry(rt)?;
        unsafe { with_vector3(ptr, instance, value) };
        Ok(())
    }
}

/// A value reconstructed from the integer return register (`rax` on x86-64) of
/// a native call, so [`Binding::call_as`] can return a typed scalar — a sized
/// integer, `bool`, `()` or a raw pointer — instead of a bare `u64`. It is for
/// results that come back in an integer register only; a `float`/`double`/
/// `Vector*` return travels in a vector register and uses the `call_f*` /
/// `call_vector*` calls instead.
pub trait FromReturnRegister {
    /// Reinterpret the raw 64-bit return register as `Self`.
    fn from_return_register(raw: u64) -> Self;
}

/// Implement [`FromReturnRegister`] for an integer type by truncating/`as`-casting
/// the raw register (the managed convention zero/sign-extends sub-width results).
macro_rules! from_return_register_int {
    ($($t:ty),* $(,)?) => {
        $(impl FromReturnRegister for $t {
            #[inline]
            fn from_return_register(raw: u64) -> Self {
                raw as $t
            }
        })*
    };
}

from_return_register_int!(u64, u32, u16, u8, i64, i32, i16, i8, usize, isize);

impl FromReturnRegister for bool {
    #[inline]
    fn from_return_register(raw: u64) -> Self {
        // A managed `bool` return is 0/1 in the low byte; any non-zero is true.
        raw & 0xff != 0
    }
}

impl FromReturnRegister for () {
    #[inline]
    fn from_return_register(_raw: u64) -> Self {}
}

impl FromReturnRegister for *const c_void {
    #[inline]
    fn from_return_register(raw: u64) -> Self {
        raw as *const c_void
    }
}

impl FromReturnRegister for *mut c_void {
    #[inline]
    fn from_return_register(raw: u64) -> Self {
        raw as *mut c_void
    }
}

// Each helper below requires `ptr` to be the native entry of a method with
// exactly the stated signature.

unsafe fn get_f32(ptr: usize, instance: u64) -> f32 {
    type F = unsafe extern "C" fn(u64) -> f32;
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance) }
}

unsafe fn get_vector2(ptr: usize, instance: u64) -> Vector2 {
    // SysV: xmm0 holds x and y. Win64: the 8-byte struct comes back in rax.
    type F = unsafe extern "C" fn(u64) -> Vector2;
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance) }
}

#[cfg(not(windows))]
unsafe fn get_vector3(ptr: usize, instance: u64) -> Vector3 {
    // SysV: x and y in xmm0, z in xmm1.
    type F = unsafe extern "C" fn(u64) -> Vector3;
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance) }
}

#[cfg(windows)]
unsafe fn get_vector3(ptr: usize, instance: u64) -> Vector3 {
    // Win64 returns a 12-byte struct through a hidden buffer, which the
    // managed convention passes after `this`. Spell that out so Rust doesn't
    // put the buffer first, as it would for an `extern "C"` struct return.
    type F = unsafe extern "C" fn(u64, *mut Vector3) -> *mut Vector3;
    let mut out = Vector3::default();
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance, &mut out) };
    out
}

unsafe fn with_f32(ptr: usize, instance: u64, value: f32) {
    type F = unsafe extern "C" fn(u64, f32);
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance, value) }
}

unsafe fn with_f64(ptr: usize, instance: u64, value: f64) {
    type F = unsafe extern "C" fn(u64, f64);
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance, value) }
}

unsafe fn with_vector2(ptr: usize, instance: u64, value: Vector2) {
    // SysV: one vector register. Win64: by value in an integer register.
    type F = unsafe extern "C" fn(u64, Vector2);
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance, value) }
}

unsafe fn with_vector3(ptr: usize, instance: u64, value: Vector3) {
    // SysV: two vector registers. Win64: by reference to a caller copy.
    type F = unsafe extern "C" fn(u64, Vector3);
    unsafe { std::mem::transmute::<usize, F>(ptr)(instance, value) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_returns_convert_from_the_register() {
        assert_eq!(
            u64::from_return_register(0xdead_beef_cafe_babe),
            0xdead_beef_cafe_babe
        );
        // Sub-width integers take the low bits.
        assert_eq!(u32::from_return_register(0x1_0000_0001), 1);
        assert_eq!(u8::from_return_register(0x1ff), 0xff);
        // Signed values round-trip through the register bit pattern.
        assert_eq!(i64::from_return_register((-5i64) as u64), -5);
        assert_eq!(i32::from_return_register((-5i64) as u64), -5);
        assert_eq!(usize::from_return_register(42), 42);
    }

    #[test]
    fn bool_return_reads_the_low_byte() {
        assert!(bool::from_return_register(1));
        assert!(bool::from_return_register(0x101)); // low byte 0x01
        assert!(!bool::from_return_register(0));
        assert!(!bool::from_return_register(0x100)); // low byte 0x00
    }

    #[test]
    fn unit_and_pointer_returns() {
        // A `()` return discards the register.
        <() as FromReturnRegister>::from_return_register(7);
        assert_eq!(
            <*const c_void>::from_return_register(0x1234),
            0x1234usize as *const c_void
        );
        assert_eq!(
            <*mut c_void>::from_return_register(0x5678),
            0x5678usize as *mut c_void
        );
    }

    /// The >3-argument slice dispatch and typed conversion that `call4`/`call5`/
    /// `call_n`/`call_as` compose: a slice is passed through `call_native` to a
    /// stand-in managed method, then the raw register is reinterpreted via
    /// [`FromReturnRegister`].
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn slice_dispatch_for_four_and_five_args() {
        extern "C" fn sum4(a: u64, b: u64, c: u64, d: u64) -> u64 {
            a + b + c + d
        }
        extern "C" fn sub5(a: u64, b: u64, c: u64, d: u64, e: u64) -> u64 {
            a.wrapping_sub(b)
                .wrapping_sub(c)
                .wrapping_sub(d)
                .wrapping_sub(e)
        }

        let raw4 =
            unsafe { crate::jit::call_native(sum4 as *const () as usize, &[1, 2, 3, 4]) }.unwrap();
        assert_eq!(u64::from_return_register(raw4), 10);

        let raw5 =
            unsafe { crate::jit::call_native(sub5 as *const () as usize, &[10, 1, 2, 3, 4]) }
                .unwrap();
        assert_eq!(i64::from_return_register(raw5), 0);
    }

    // The float/vector helpers call a Rust `extern "C"` stand-in for a managed
    // method, checking that `this` and the value arrive and the result is read
    // from the right registers.
    use std::sync::Mutex;

    const THIS: u64 = 0x1234_5678_9abc;

    // The setter stand-ins record what they were passed here.
    static SEEN: Mutex<Option<(u64, [f64; 3])>> = Mutex::new(None);

    fn take_seen() -> (u64, [f64; 3]) {
        SEEN.lock()
            .unwrap()
            .take()
            .expect("stand-in was not called")
    }

    extern "C" fn fake_get_f32(this: u64) -> f32 {
        assert_eq!(this, THIS);
        1.5
    }

    extern "C" fn fake_get_vector2(this: u64) -> Vector2 {
        assert_eq!(this, THIS);
        Vector2::new(1.5, -2.25)
    }

    #[cfg(not(windows))]
    extern "C" fn fake_get_vector3(this: u64) -> Vector3 {
        assert_eq!(this, THIS);
        Vector3::new(1.5, -2.25, 3.125)
    }

    #[cfg(windows)]
    extern "C" fn fake_get_vector3(this: u64, out: *mut Vector3) -> *mut Vector3 {
        assert_eq!(this, THIS);
        unsafe { out.write(Vector3::new(1.5, -2.25, 3.125)) };
        out
    }

    extern "C" fn fake_with_f32(this: u64, v: f32) {
        *SEEN.lock().unwrap() = Some((this, [v as f64, 0.0, 0.0]));
    }

    extern "C" fn fake_with_f64(this: u64, v: f64) {
        *SEEN.lock().unwrap() = Some((this, [v, 0.0, 0.0]));
    }

    extern "C" fn fake_with_vector2(this: u64, v: Vector2) {
        *SEEN.lock().unwrap() = Some((this, [v.x as f64, v.y as f64, 0.0]));
    }

    extern "C" fn fake_with_vector3(this: u64, v: Vector3) {
        *SEEN.lock().unwrap() = Some((this, [v.x as f64, v.y as f64, v.z as f64]));
    }

    #[test]
    fn getters_read_float_results() {
        unsafe {
            assert_eq!(get_f32(fake_get_f32 as *const () as usize, THIS), 1.5);
            assert_eq!(
                get_vector2(fake_get_vector2 as *const () as usize, THIS),
                Vector2::new(1.5, -2.25)
            );
            assert_eq!(
                get_vector3(fake_get_vector3 as *const () as usize, THIS),
                Vector3::new(1.5, -2.25, 3.125)
            );
        }
    }

    #[test]
    fn setters_pass_this_and_value() {
        unsafe {
            with_f32(fake_with_f32 as *const () as usize, THIS, 0.75);
            assert_eq!(take_seen(), (THIS, [0.75, 0.0, 0.0]));
            with_f64(fake_with_f64 as *const () as usize, THIS, -1.0);
            assert_eq!(take_seen(), (THIS, [-1.0, 0.0, 0.0]));
            with_vector2(
                fake_with_vector2 as *const () as usize,
                THIS,
                Vector2::new(4.0, 5.5),
            );
            assert_eq!(take_seen(), (THIS, [4.0, 5.5, 0.0]));
            with_vector3(
                fake_with_vector3 as *const () as usize,
                THIS,
                Vector3::new(4.0, 5.5, -6.0),
            );
            assert_eq!(take_seen(), (THIS, [4.0, 5.5, -6.0]));
        }
    }
}
