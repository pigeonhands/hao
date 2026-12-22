//! Hooks that take any method: the callback gets the saved argument
//! registers and a description of where each parameter is.

use std::ffi::c_void;

use native::abi::{ArgPlan, CallPlan, Loc, RetPlan};

use super::{
    code_address, element, hook_state, install_with_state,
    native_layout::{native_convention, native_type},
    TypeInfo,
};
use crate::{Method, Result};

/// Where the calling convention of the game's code puts a method parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParamSlot {
    /// An integer or pointer in the integer argument register of this index:
    /// `rdi, rsi, rdx, rcx, r8, r9` in System V code and `rcx, rdx, r8, r9`
    /// in Windows x64 code, as [`hooking::SavedRegs::read_int`] numbers them.
    IntReg(u8),
    /// A float in the SSE argument register of this index (`xmm<index>`).
    FloatReg(u8),
    /// On the stack, this many bytes from the first stack argument (past the
    /// shadow space in Windows x64 code). The saved registers don't hold it.
    Stack {
        /// The offset from the first stack argument.
        offset: u32,
    },
    /// Not in one place a callback can read as a whole: a struct split over
    /// several registers, a struct the caller passes the address of, or a
    /// parameter whose type (or one before it) could not be laid out.
    Unmapped,
}

/// One parameter of a hooked method, mapped to its ABI slot at install time.
#[derive(Debug, Clone)]
pub struct GenericParam {
    /// Where the argument is when the hook runs.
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
/// entry, followed by the declared parameters, each with its ABI slot.
#[derive(Debug, Clone)]
pub struct GenericHookMeta {
    /// Every parameter, `this` first for instance methods.
    pub params: Vec<GenericParam>,
    /// The method's managed return type.
    pub return_type: TypeInfo,
    /// Whether the method returns a struct through a hidden pointer, which
    /// the caller passes in the first integer argument register (before
    /// `this`). Overriding such a return means writing the struct there and
    /// returning that pointer.
    pub return_through_pointer: bool,
    /// Whether the first entry of [`GenericHookMeta::params`] is `this`.
    pub is_instance: bool,
    /// The managed signature, as [`Method::signature`] gives it.
    pub signature: String,
}

type GenericHookCallback = Box<
    dyn Fn(usize, &GenericHookMeta, &hooking::SavedRegs) -> hooking::DispatchResult + Send + Sync,
>;

struct GenericHookEntry {
    meta: GenericHookMeta,
    convention: hooking::RegisterConvention,
    callback: GenericHookCallback,
}

/// Where `convention` puts each of `parameters` (the instance included) of a
/// compiled method returning `return_type`, and whether it returns through a
/// hidden pointer. A `None` type is one that couldn't be laid out.
///
/// Compiled methods are plain C functions: the parameters, then a trailing
/// `MethodInfo*`.
pub(super) fn place_parameters(
    convention: hooking::RegisterConvention,
    parameters: &[Option<native::Type>],
    return_type: Option<native::Type>,
) -> (Vec<ParamSlot>, bool) {
    let unmapped = || (vec![ParamSlot::Unmapped; parameters.len()], false);
    // Without the return type, a hidden pointer may or may not shift every
    // parameter.
    let Some(return_type) = return_type else {
        return unmapped();
    };
    // Each parameter's place depends only on those before it, so the ones up
    // to the first unknown type can still be placed.
    let known: Vec<native::Type> = parameters.iter().map_while(Clone::clone).collect();
    let (call_convention, flavor) = native_convention(convention);
    let mut builder = native::types::Signature::builder().conv(call_convention);
    for parameter in &known {
        builder = builder.arg(parameter.clone());
    }
    if known.len() == parameters.len() {
        builder = builder.arg(native::Type::Pointer);
    }
    let Ok(signature) = builder.ret(return_type).build() else {
        return unmapped();
    };
    let plan = CallPlan::new(&signature, flavor);
    let mut slots: Vec<ParamSlot> = plan.args.iter().take(known.len()).map(slot_of).collect();
    slots.resize(parameters.len(), ParamSlot::Unmapped);
    (slots, matches!(plan.ret, RetPlan::Indirect { .. }))
}

/// The one place an argument is in, if it is in one.
fn slot_of(argument: &ArgPlan) -> ParamSlot {
    let ArgPlan::Value(pieces) = argument else {
        // `ByRef`: the register or stack slot holds the address of a copy.
        return ParamSlot::Unmapped;
    };
    match pieces.as_slice() {
        [piece] => match piece.loc {
            Loc::Gpr(index) => ParamSlot::IntReg(index),
            Loc::Sse(index) => ParamSlot::FloatReg(index),
            Loc::Stack(offset) => ParamSlot::Stack { offset },
            // `Loc` is another crate's `#[non_exhaustive]` enum.
            _ => ParamSlot::Unmapped,
        },
        // A struct passed in memory is contiguous on the stack.
        [first, rest @ ..] => match first.loc {
            Loc::Stack(offset) if rest.iter().all(|piece| matches!(piece.loc, Loc::Stack(_))) => {
                ParamSlot::Stack { offset }
            }
            _ => ParamSlot::Unmapped,
        },
        [] => ParamSlot::Unmapped,
    }
}

impl Method {
    /// Hooks this method with a generic callback that receives the saved
    /// argument registers and metadata about each parameter's type and ABI
    /// slot. The callback inspects or modifies arguments through
    /// [`hooking::SavedRegs`] and returns a [`hooking::DispatchResult`] to pass
    /// through to the original or override the return value.
    ///
    /// Unlike [`Method::hook`], the callback doesn't need to declare the
    /// method's parameter types at compile time — they are mapped to ABI
    /// slots at install time using Il2Cpp metadata, value types by the
    /// layout of their fields.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::Il2Cpp;
    /// fn f(il2cpp: &'static Il2Cpp) -> hao_il2cpp_runtime::Result<()> {
    ///     let heal = il2cpp
    ///         .class("Assembly-CSharp", "Game", "PlayerHealth")?
    ///         .method("Heal", 2)?;
    ///     heal.hook_generic(|original, meta, regs| {
    ///         // Read the second declared parameter (index 1 if instance method,
    ///         // since index 0 is `this`).
    ///         let amount = regs.read_int(1);
    ///         // Double it and pass through to the original.
    ///         regs.write_int(1, amount * 2);
    ///         hooking::DispatchResult::Passthrough
    ///     })?;
    ///     Ok(())
    /// }
    /// ```
    ///
    /// Parameters are placed by the calling convention of the game's code
    /// (System V on Linux, Windows x64 on Windows): see [`ParamSlot`].
    pub fn hook_generic(
        &self,
        callback: impl Fn(usize, &GenericHookMeta, &hooking::SavedRegs) -> hooking::DispatchResult
            + Send
            + Sync
            + 'static,
    ) -> Result<crate::MethodHook> {
        let code = self.code()?;
        let convention = hooking::RegisterConvention::host();
        let entry = GenericHookEntry {
            meta: self.build_generic_meta(convention),
            convention,
            callback: Box::new(callback),
        };
        // SAFETY: `generic_hook_dispatch` takes the context for a
        // `GenericHookEntry`.
        let (hook, _) = unsafe {
            install_with_state(code_address(code)?, entry, |hook| {
                hook.register_convention(convention)
                    .detour_save_registers(generic_hook_dispatch)
                    .map(hooking::SavedRegisterHook::into_hook)
            })
        }?;
        tracing::debug!(method = %self.signature(), ?code, "hooked (generic)");
        Ok(crate::MethodHook(hook))
    }

    fn build_generic_meta(&self, convention: hooking::RegisterConvention) -> GenericHookMeta {
        let api = &self.il2cpp.api;
        let is_instance = self.is_instance();
        let mut params = Vec::new();
        let mut native_types = Vec::new();
        if is_instance {
            native_types.push(Some(native::Type::Pointer));
            params.push(GenericParam {
                slot: ParamSlot::Unmapped,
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
        }
        for index in 0..self.parameter_count() {
            let parameter_type = unsafe { (api.il2cpp_method_get_param)(self.ptr, index) };
            native_types.push(native_type(self.il2cpp, parameter_type, convention));
            params.push(GenericParam {
                slot: ParamSlot::Unmapped,
                type_info: self.type_info(parameter_type),
                name: self.parameter_name(index),
            });
        }
        let return_type = unsafe { (api.il2cpp_method_get_return_type)(self.ptr) };
        let (slots, return_through_pointer) = place_parameters(
            convention,
            &native_types,
            native_type(self.il2cpp, return_type, convention),
        );
        for (param, slot) in params.iter_mut().zip(slots) {
            param.slot = slot;
        }
        GenericHookMeta {
            params,
            return_type: self.type_info(return_type),
            return_through_pointer,
            is_instance,
            signature: self.signature(),
        }
    }
}

/// The dispatch of every generic hook; the hook's context word gives its entry.
extern "C" fn generic_hook_dispatch(
    original: std::ptr::NonNull<c_void>,
    int_regs: *mut u64,
    sse_regs: *mut [u8; 16],
) -> hooking::DispatchResult {
    // SAFETY: `hook_generic` made the hook, with a `GenericHookEntry` state.
    let entry = unsafe { hook_state::<GenericHookEntry>(original) };
    // SAFETY: the hook's trampoline passes its own saved registers, saved by
    // the convention the hook was made with.
    let regs = unsafe {
        hooking::SavedRegs::from_raw_with_convention(entry.convention, int_regs, sse_regs)
    };

    let action = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        (entry.callback)(original.as_ptr() as usize, &entry.meta, &regs)
    }));

    match action {
        Ok(a) => a,
        Err(_) => {
            tracing::error!("generic hook callback panicked, calling original");
            hooking::DispatchResult::Passthrough
        }
    }
}
