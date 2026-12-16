//! [`Binding`] calls for methods that take or return `float`, `double`,
//! `Vector2` or `Vector3`.
//!
//! [`Binding::call1`] and friends pass every argument in an integer register
//! and read the result from `rax`, which is only right for integers, `bool`s,
//! enums and object references. Floats and small all-float structs travel in
//! vector registers (`xmm0`, …) instead, so these calls go through a function
//! pointer typed with the real Rust types and let the compiler place them.
//!
//! The resolved pointer is the method's JIT'd code, which uses CoreCLR's
//! managed calling convention. On x86-64 that is the platform C ABI (SysV on
//! Linux, Win64 on Windows) for these shapes, with one difference: when a
//! result needs a hidden return buffer, the managed convention passes it
//! *after* `this` rather than first. Only `Vector3` on Windows needs one, and
//! [`Binding::call_vector3`] passes it in that position.

use hao_runtime::{Result, Runtime};

use crate::binding::Binding;
use crate::math::{Vector2, Vector3};

impl Binding {
    /// Call an instance method that takes no parameters and returns a
    /// `float` (`f32`), such as `Node2D.get_Rotation`.
    pub fn call_f32(&self, rt: &Runtime, instance: u64) -> Result<f32> {
        let ptr = self.resolve(rt)?;
        Ok(unsafe { get_f32(ptr, instance) })
    }

    /// Call a method whose arguments are all integers or pointers (up to
    /// three, including `this`) and that returns a `double` (`f64`), such as
    /// `Timer.get_TimeLeft` or the static `Performance.GetMonitor`.
    pub fn call_f64(&self, rt: &Runtime, args: &[u64]) -> Result<f64> {
        let ptr = self.resolve(rt)?;
        Ok(unsafe { hao_runtime::jit::call_native_float(ptr, args) })
    }

    /// Call an instance method that takes no parameters and returns a
    /// `Vector2`, such as `Node2D.get_Position`.
    pub fn call_vector2(&self, rt: &Runtime, instance: u64) -> Result<Vector2> {
        let ptr = self.resolve(rt)?;
        Ok(unsafe { get_vector2(ptr, instance) })
    }

    /// Call an instance method that takes no parameters and returns a
    /// `Vector3`, such as `Node3D.get_Position`.
    pub fn call_vector3(&self, rt: &Runtime, instance: u64) -> Result<Vector3> {
        let ptr = self.resolve(rt)?;
        Ok(unsafe { get_vector3(ptr, instance) })
    }

    /// Call an instance method that takes one `float` (`f32`) and returns
    /// nothing, such as `Node2D.set_Rotation`.
    pub fn call_with_f32(&self, rt: &Runtime, instance: u64, value: f32) -> Result<()> {
        let ptr = self.resolve(rt)?;
        unsafe { with_f32(ptr, instance, value) };
        Ok(())
    }

    /// Call an instance method that takes one `double` (`f64`) and returns
    /// nothing, such as `Timer.set_WaitTime`.
    pub fn call_with_f64(&self, rt: &Runtime, instance: u64, value: f64) -> Result<()> {
        let ptr = self.resolve(rt)?;
        unsafe { with_f64(ptr, instance, value) };
        Ok(())
    }

    /// Call an instance method that takes one `Vector2` and returns nothing,
    /// such as `Node2D.set_Position`.
    pub fn call_with_vector2(&self, rt: &Runtime, instance: u64, value: Vector2) -> Result<()> {
        let ptr = self.resolve(rt)?;
        unsafe { with_vector2(ptr, instance, value) };
        Ok(())
    }

    /// Call an instance method that takes one `Vector3` and returns nothing,
    /// such as `Node3D.set_Position`.
    pub fn call_with_vector3(&self, rt: &Runtime, instance: u64, value: Vector3) -> Result<()> {
        let ptr = self.resolve(rt)?;
        unsafe { with_vector3(ptr, instance, value) };
        Ok(())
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
    //! Each helper calls a Rust `extern "C"` stand-in for a managed method,
    //! checking that `this` and the value arrive and the result is read from
    //! the right registers.

    use std::sync::Mutex;

    use super::*;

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
