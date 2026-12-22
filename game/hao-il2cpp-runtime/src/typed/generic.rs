//! Hooks that take any method: the callback gets the saved argument
//! registers and a description of where each parameter is.

#[cfg(all(target_arch = "x86_64", not(windows)))]
use std::ffi::c_void;

#[cfg(target_arch = "x86_64")]
use super::TypeInfo;
#[cfg(all(target_arch = "x86_64", not(windows)))]
use super::{callback, code_address, element, register};
#[cfg(target_arch = "x86_64")]
use crate::{Error, Method, Result};

/// How a method parameter maps to the System V AMD64 ABI.
#[cfg(target_arch = "x86_64")]
#[derive(Debug, Clone, Copy)]
pub enum ParamSlot {
    /// Integer/pointer in register index 0..5 (rdi, rsi, rdx, rcx, r8, r9).
    IntReg(u8),
    /// Float in SSE register index 0..7 (xmm0..xmm7).
    FloatReg(u8),
}

/// One parameter of a hooked method, mapped to its ABI slot at install time.
#[cfg(target_arch = "x86_64")]
#[derive(Debug, Clone)]
pub struct GenericParam {
    /// Which register holds the argument when the hook runs.
    pub slot: ParamSlot,
    /// The parameter's managed type.
    pub type_info: TypeInfo,
    /// The declared name, `this` for the instance (release builds may strip
    /// names to `arg0`, `arg1`, ...).
    pub name: String,
}

/// Metadata about a generically-hooked method, built once at install time.
///
/// The `params` list includes the instance pointer (if any) as the first
/// entry, followed by the declared parameters. Each is mapped to its ABI
/// register slot.
#[cfg(target_arch = "x86_64")]
#[derive(Debug, Clone)]
pub struct GenericHookMeta {
    /// The register-passed parameters, `this` first for instance methods.
    /// Parameters past the last free register are left out.
    pub params: Vec<GenericParam>,
    /// The method's managed return type.
    pub return_type: TypeInfo,
    /// Whether the first entry of [`GenericHookMeta::params`] is `this`.
    pub is_instance: bool,
    /// The managed signature, as [`Method::signature`] gives it.
    pub signature: String,
}

#[cfg(all(target_arch = "x86_64", not(windows)))]
type GenericHookCallback = Box<
    dyn Fn(usize, &GenericHookMeta, &hooking::SavedRegs) -> hooking::DispatchResult + Send + Sync,
>;

#[cfg(all(target_arch = "x86_64", not(windows)))]
struct GenericHookEntry {
    meta: GenericHookMeta,
    callback: GenericHookCallback,
}

#[cfg(target_arch = "x86_64")]
impl Method {
    /// Hooks this method with a generic callback that receives the saved
    /// argument registers and metadata about each parameter's type and ABI
    /// slot. The callback inspects or modifies arguments through
    /// [`hooking::SavedRegs`] and returns a [`hooking::DispatchResult`] to pass
    /// through to the original or override the return value.
    ///
    /// Unlike [`Method::hook`], the callback doesn't need to declare the
    /// method's parameter types at compile time — they are mapped to ABI
    /// registers at install time using Il2Cpp metadata.
    ///
    /// ```no_run
    /// # use hao_il2cpp_runtime::Il2Cpp;
    /// # fn f(il2cpp: &'static Il2Cpp) -> hao_il2cpp_runtime::Result<()> {
    /// let heal = il2cpp
    ///     .class("Assembly-CSharp", "Game", "PlayerHealth")?
    ///     .method("Heal", 2)?;
    /// heal.hook_generic(|original, meta, regs| {
    ///     // Read the second declared parameter (index 1 if instance method,
    ///     // since index 0 is `this`).
    ///     let amount = regs.read_int(1);
    ///     // Double it and pass through to the original.
    ///     regs.write_int(1, amount * 2);
    ///     hooking::DispatchResult::Passthrough
    /// })?;
    /// # Ok(()) }
    /// ```
    ///
    /// Parameters are mapped to registers by the System V AMD64 calling
    /// convention, so this is only available on x86_64 Unix; on Windows x64 it
    /// returns [`Error::Unsupported`].
    #[cfg(all(target_arch = "x86_64", not(windows)))]
    pub fn hook_generic(
        &self,
        callback: impl Fn(usize, &GenericHookMeta, &hooking::SavedRegs) -> hooking::DispatchResult
            + Send
            + Sync
            + 'static,
    ) -> Result<crate::MethodHook> {
        let code = self.code()?;
        let meta = self.build_generic_meta();
        let entry = GenericHookEntry {
            meta,
            callback: Box::new(callback),
        };

        // A plain dispatch fn, never swapped: the `Hook` form of the hook is
        // all `MethodHook` needs.
        let mut hook = unsafe {
            hooking::Hook::create_save_registers(code_address(code)?, generic_hook_dispatch)
        }
        .map_err(Error::Hook)?
        .into_hook();

        let stub_addr = hook.original_function().as_ptr() as usize;
        register(stub_addr, entry);

        unsafe { hook.apply_hook() }.map_err(Error::Hook)?;
        tracing::debug!(method = %self.signature(), ?code, "hooked (generic)");
        Ok(crate::MethodHook(hook))
    }

    /// Unsupported on Windows x64: parameters are mapped to registers by the
    /// System V calling convention.
    #[cfg(all(target_arch = "x86_64", windows))]
    pub fn hook_generic(
        &self,
        callback: impl Fn(usize, &GenericHookMeta, &hooking::SavedRegs) -> hooking::DispatchResult
            + Send
            + Sync
            + 'static,
    ) -> Result<crate::MethodHook> {
        drop(callback);
        Err(Error::Unsupported(format!(
            "hook_generic of `{}` on Windows x64 (register mapping is System V only)",
            self.name()
        )))
    }

    #[cfg(all(target_arch = "x86_64", not(windows)))]
    fn build_generic_meta(&self) -> GenericHookMeta {
        let is_instance = self.is_instance();
        let param_count = self.parameter_count();

        let mut params = Vec::new();
        let mut int_idx: u8 = 0;
        let mut float_idx: u8 = 0;

        if is_instance {
            params.push(GenericParam {
                slot: ParamSlot::IntReg(int_idx),
                type_info: TypeInfo {
                    element: element::OBJECT,
                    value_type: false,
                    is_enum: false,
                    byref: false,
                    namespace: "",
                    name: "",
                },
                name: "this".to_owned(),
            });
            int_idx += 1;
        }

        for i in 0..param_count {
            let ty = unsafe { (self.il2cpp.api.il2cpp_method_get_param)(self.ptr, i) };
            let info = self.type_info(ty);
            let name = self.parameter_name(i);

            let is_float = matches!(info.element, element::R4 | element::R8) && !info.byref;
            let slot = if is_float {
                if float_idx < 8 {
                    let s = ParamSlot::FloatReg(float_idx);
                    float_idx += 1;
                    s
                } else {
                    continue;
                }
            } else if int_idx < 6 {
                let s = ParamSlot::IntReg(int_idx);
                int_idx += 1;
                s
            } else {
                continue;
            };

            params.push(GenericParam {
                slot,
                type_info: info,
                name,
            });
        }

        let ret_ty = unsafe { (self.il2cpp.api.il2cpp_method_get_return_type)(self.ptr) };

        GenericHookMeta {
            params,
            return_type: self.type_info(ret_ty),
            is_instance,
            signature: self.signature(),
        }
    }
}

/// Called from hooking's `save_registers_trampoline` via the dispatch shim.
#[cfg(all(target_arch = "x86_64", not(windows)))]
extern "C" fn generic_hook_dispatch(
    original: std::ptr::NonNull<c_void>,
    int_regs: *mut u64,
    sse_regs: *mut [u8; 16],
) -> hooking::DispatchResult {
    let original = original.as_ptr() as usize;
    let Some(entry) = callback::<GenericHookEntry>(original) else {
        // No callback registered yet: let the original run.
        return hooking::DispatchResult::Passthrough;
    };
    // SAFETY: the hook's trampoline passes its own saved registers.
    let regs = unsafe { hooking::SavedRegs::from_raw(int_regs, sse_regs) };

    let action = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        (entry.callback)(original, &entry.meta, &regs)
    }));

    match action {
        Ok(a) => a,
        Err(_) => {
            tracing::error!("generic hook callback panicked, calling original");
            hooking::DispatchResult::Passthrough
        }
    }
}
