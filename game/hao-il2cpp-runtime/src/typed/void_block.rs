//! A hook that can switch a `void` method off.

#[cfg(all(target_arch = "x86_64", not(windows)))]
use super::{callback, code_address, register};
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
    /// # use hao_il2cpp_runtime::Il2Cpp;
    /// # fn f(il2cpp: &'static Il2Cpp) -> hao_il2cpp_runtime::Result<()> {
    /// let damage = il2cpp
    ///     .class("Assembly-CSharp", "Actors", "PlayerHealth")?
    ///     .method("DamagePlayer", 3)?;
    /// let hook = damage.hook_void_block()?;
    /// hook.set_blocked(true); // godmode — DamagePlayer is now a no-op
    /// # Ok(()) }
    /// ```
    ///
    /// The trampoline follows the System V AMD64 calling convention, so this
    /// is only available on x86_64 Unix; on Windows x64 it returns
    /// [`Error::Unsupported`].
    #[cfg(all(target_arch = "x86_64", not(windows)))]
    pub fn hook_void_block(&self) -> Result<VoidBlockHook> {
        let ret = self.return_type_name();
        if ret != "System.Void" {
            return Err(Error::Signature(format!(
                "hook_void_block requires a void method, but `{}` returns {}",
                self.name(),
                ret,
            )));
        }

        let code = self.code()?;
        let state = Box::leak(Box::new(std::sync::atomic::AtomicBool::new(false)));
        let state_ptr = state as *const std::sync::atomic::AtomicBool;

        let mut hook = unsafe {
            hooking::Hook::create(
                code_address(code)?,
                code_address(void_block_trampoline as *const ())?,
            )
        }
        .map_err(Error::Hook)?;
        let original = hook.original_function().as_ptr() as usize;
        register(original, state_ptr as usize);
        unsafe { hook.apply_hook() }.map_err(Error::Hook)?;

        tracing::debug!(method = %self.signature(), ?code, "hooked (void block)");

        Ok(VoidBlockHook {
            state,
            _hook: crate::MethodHook(hook),
        })
    }

    /// Unsupported on Windows x64: the void-block trampoline is written for
    /// the System V calling convention.
    #[cfg(all(target_arch = "x86_64", windows))]
    pub fn hook_void_block(&self) -> Result<VoidBlockHook> {
        Err(Error::Unsupported(format!(
            "hook_void_block of `{}` on Windows x64 (the trampoline is System V only)",
            self.name()
        )))
    }
}

/// A hook that conditionally blocks a void method. Created by
/// [`Method::hook_void_block`].
pub struct VoidBlockHook {
    /// The flag that controls whether the method is blocked.
    pub state: &'static std::sync::atomic::AtomicBool,
    _hook: crate::MethodHook,
}

impl VoidBlockHook {
    /// When `true`, calls to the hooked method return immediately.
    pub fn set_blocked(&self, blocked: bool) {
        self.state
            .store(blocked, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether calls to the hooked method are currently skipped.
    pub fn is_blocked(&self) -> bool {
        self.state.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Looks up the block flag for the hook whose original function stub is at
/// `original`. Called from the naked trampoline.
#[cfg(all(target_arch = "x86_64", not(windows)))]
extern "C" fn void_block_check(original: usize) -> bool {
    let Some(state_ptr) = callback::<usize>(original) else {
        return false; // no block-state registered: don't block.
    };
    let state = unsafe { &*(*state_ptr as *const std::sync::atomic::AtomicBool) };
    state.load(std::sync::atomic::Ordering::Relaxed)
}

/// Generic trampoline for [`Method::hook_void_block`]. Preserves all
/// argument registers (integer and SSE) so it works for any void method
/// regardless of parameter types.
#[unsafe(naked)]
#[cfg(all(target_arch = "x86_64", not(windows)))]
unsafe extern "C" fn void_block_trampoline() {
    // The hooking crate's redirect stub puts the original function pointer
    // in r10 and a checksum in r11 before jumping here.
    core::arch::naked_asm!(
        // Save callee-saved register we'll use to hold the original ptr.
        "push rbx",

        // Verify and capture the original function pointer from r10/r11.
        "mov rbx, r10",
        "movabs rax, 0xDEADBEEFCAFEBABE",
        "xor rax, r10",
        "cmp rax, r11",
        "jne 9f",

        // Save all integer argument registers.
        "push rdi",
        "push rsi",
        "push rdx",
        "push rcx",
        "push r8",
        "push r9",

        // Save all SSE argument registers (8 × 16 = 128 bytes).
        "sub rsp, 0x80",
        "movdqu [rsp+0x00], xmm0",
        "movdqu [rsp+0x10], xmm1",
        "movdqu [rsp+0x20], xmm2",
        "movdqu [rsp+0x30], xmm3",
        "movdqu [rsp+0x40], xmm4",
        "movdqu [rsp+0x50], xmm5",
        "movdqu [rsp+0x60], xmm6",
        "movdqu [rsp+0x70], xmm7",

        // Check if this hook is blocked.
        // void_block_check(original: usize) -> bool
        "mov rdi, rbx",
        "call {check}",
        "test al, al",
        "jnz 2f",

        // Not blocked — restore registers and tail-call original.
        "movdqu xmm0, [rsp+0x00]",
        "movdqu xmm1, [rsp+0x10]",
        "movdqu xmm2, [rsp+0x20]",
        "movdqu xmm3, [rsp+0x30]",
        "movdqu xmm4, [rsp+0x40]",
        "movdqu xmm5, [rsp+0x50]",
        "movdqu xmm6, [rsp+0x60]",
        "movdqu xmm7, [rsp+0x70]",
        "add rsp, 0x80",
        "pop r9",
        "pop r8",
        "pop rcx",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "mov rax, rbx",
        "pop rbx",
        "jmp rax",

        "2:",
        // Blocked — clean up and return (method is void).
        "add rsp, 0x80",
        "pop r9",
        "pop r8",
        "pop rcx",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "pop rbx",
        "ret",

        "9:",
        // Checksum mismatch — not in a hook, just return.
        "pop rbx",
        "ret",

        check = sym void_block_check,
    );
}
