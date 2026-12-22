//! A hook that can switch a `void` method off.

use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_arch = "x86_64")]
use super::{code_address, hook_state, install_with_state};
use crate::{Error, Method, Result};

impl Method {
    /// Hooks a **void** method with a conditional block: when
    /// [`VoidBlockHook::set_blocked`]`(true)` is active, calls to the method
    /// return immediately without running the original code.
    ///
    /// Works for any void method regardless of its parameter types — the
    /// trampoline preserves all argument registers and either tail-calls the
    /// original or returns.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::Il2Cpp;
    /// fn f(il2cpp: &'static Il2Cpp) -> hao_il2cpp_runtime::Result<()> {
    ///     let damage = il2cpp
    ///         .class("Assembly-CSharp", "Actors", "PlayerHealth")?
    ///         .method("DamagePlayer", 3)?;
    ///     let hook = damage.hook_void_block()?;
    ///     hook.set_blocked(true); // godmode — DamagePlayer is now a no-op
    ///     Ok(())
    /// }
    /// ```
    ///
    /// Only on x86_64, where the hook saves and restores the argument
    /// registers around the check; elsewhere it returns
    /// [`Error::Unsupported`].
    pub fn hook_void_block(&self) -> Result<VoidBlockHook> {
        let ret = self.return_type_name();
        if ret != "System.Void" {
            return Err(Error::Signature(format!(
                "hook_void_block requires a void method, but `{}` returns {}",
                self.name(),
                ret,
            )));
        }
        self.install_void_block()
    }

    #[cfg(target_arch = "x86_64")]
    fn install_void_block(&self) -> Result<VoidBlockHook> {
        let code = self.code()?;
        // SAFETY: `void_block_dispatch` takes the context for an `AtomicBool`.
        let (hook, state) = unsafe {
            install_with_state(code_address(code)?, AtomicBool::new(false), |hook| {
                hook.detour_save_registers(void_block_dispatch)
                    .map(hooking::SavedRegisterHook::into_hook)
            })
        }?;
        tracing::debug!(method = %self.signature(), ?code, "hooked (void block)");
        Ok(VoidBlockHook {
            state,
            _hook: crate::MethodHook(hook),
        })
    }

    #[cfg(not(target_arch = "x86_64"))]
    fn install_void_block(&self) -> Result<VoidBlockHook> {
        Err(Error::Unsupported(format!(
            "hook_void_block of `{}` on this architecture",
            self.name()
        )))
    }
}

/// A hook that conditionally blocks a void method. Created by
/// [`Method::hook_void_block`].
pub struct VoidBlockHook {
    /// The flag that controls whether the method is blocked.
    pub state: &'static AtomicBool,
    _hook: crate::MethodHook,
}

impl VoidBlockHook {
    /// When `true`, calls to the hooked method return immediately.
    pub fn set_blocked(&self, blocked: bool) {
        self.state.store(blocked, Ordering::Relaxed);
    }

    /// Whether calls to the hooked method are currently skipped.
    pub fn is_blocked(&self) -> bool {
        self.state.load(Ordering::Relaxed)
    }
}

/// Skips the original, returning nothing, while the hook's flag is set. It
/// reads no argument, so it serves either calling convention.
#[cfg(target_arch = "x86_64")]
extern "C" fn void_block_dispatch(
    original: std::ptr::NonNull<std::ffi::c_void>,
    _int_regs: *mut u64,
    _sse_regs: *mut [u8; 16],
) -> hooking::DispatchResult {
    // SAFETY: `install_void_block` made the hook, with an `AtomicBool` state.
    let blocked = unsafe { hook_state::<AtomicBool>(original) };
    if blocked.load(Ordering::Relaxed) {
        hooking::DispatchResult::OverrideInt(0)
    } else {
        hooking::DispatchResult::Passthrough
    }
}
