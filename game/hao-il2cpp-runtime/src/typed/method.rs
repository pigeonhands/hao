//! A method's signature, and typed hooks and calls checked against it.

use super::{
    code_address, element, install_with_state, HookCallback, Il2CppValue, MethodArgs, Parameter,
    TypeInfo, ValueCheck,
};
use crate::{Error, Il2Cpp, Method, Ptr, Result};

impl Il2Cpp {
    /// What the type `ty` (an `Il2CppType*`) is.
    pub(crate) fn type_info(&self, ty: Ptr) -> TypeInfo {
        let api = &self.api;
        unsafe {
            let mut element = (api.il2cpp_type_get_type)(ty);
            let byref = (api.il2cpp_type_is_byref)(ty);
            let class = (api.il2cpp_type_get_class_or_element_class)(ty);
            let value_type = match element {
                element::VALUETYPE => true,
                element::GENERICINST => !class.is_null() && (api.il2cpp_class_is_valuetype)(class),
                _ => false,
            };
            let is_enum = element == element::VALUETYPE
                && !class.is_null()
                && (api.il2cpp_class_is_enum)(class);
            if is_enum {
                element = (api.il2cpp_type_get_type)((api.il2cpp_class_enum_basetype)(class));
            }
            let (namespace, name) = if class.is_null() {
                ("", "")
            } else {
                (
                    crate::c_str((api.il2cpp_class_get_namespace)(class)),
                    crate::c_str((api.il2cpp_class_get_name)(class)),
                )
            };
            TypeInfo {
                element,
                value_type,
                is_enum,
                byref,
                namespace,
                name,
            }
        }
    }
}

impl Method {
    pub(super) fn type_info(&self, ty: Ptr) -> TypeInfo {
        self.il2cpp.type_info(ty)
    }

    fn type_name(&self, ty: Ptr) -> String {
        self.il2cpp.type_name(ty).unwrap_or_else(|| "?".into())
    }

    /// Whether the method takes an instance (`this`) as its first argument,
    /// i.e. isn't static.
    pub fn is_instance(&self) -> bool {
        unsafe { (self.il2cpp.api.il2cpp_method_is_instance)(self.ptr) }
    }

    /// The number of declared parameters, not counting `this` or the trailing `MethodInfo*`.
    pub fn parameter_count(&self) -> u32 {
        unsafe { (self.il2cpp.api.il2cpp_method_get_param_count)(self.ptr) }
    }

    /// The managed name of the return type, e.g. `System.Int32`.
    pub fn return_type_name(&self) -> String {
        self.type_name(unsafe { (self.il2cpp.api.il2cpp_method_get_return_type)(self.ptr) })
    }

    /// The managed type name of parameter `index`, e.g. `System.Single`.
    pub fn parameter_type_name(&self, index: u32) -> String {
        self.type_name(unsafe { (self.il2cpp.api.il2cpp_method_get_param)(self.ptr, index) })
    }

    /// The declared name of parameter `index`, e.g. `amount`. Release builds
    /// often strip these to `arg0`, `arg1`, ...
    pub fn parameter_name(&self, index: u32) -> String {
        let name = unsafe { (self.il2cpp.api.il2cpp_method_get_param_name)(self.ptr, index) };
        unsafe { crate::c_str(name) }.to_owned()
    }

    /// The parameters, each with its name and type name.
    pub fn parameters(&self) -> impl Iterator<Item = Parameter> + '_ {
        (0..self.parameter_count()).map(move |i| Parameter {
            name: self.parameter_name(i),
            type_name: self.parameter_type_name(i),
        })
    }

    /// The managed signature, e.g. `System.Int32 Heal(System.Single, System.Boolean)`,
    /// built from [`Method::return_type_name`], [`Method::name`] and [`Method::parameters`].
    pub fn signature(&self) -> String {
        let params: Vec<String> = self.parameters().map(|p| p.type_name).collect();
        format!(
            "{}{} {}({})",
            if self.is_instance() { "" } else { "static " },
            self.return_type_name(),
            self.name(),
            params.join(", ")
        )
    }

    /// Checks `params` (with the instance first for instance methods) and `ret` against the method.
    fn check(&self, params: &[ValueCheck], ret: ValueCheck) -> Result<()> {
        let api = &self.il2cpp.api;
        let instance = self.is_instance() as usize;
        let count = self.parameter_count() as usize;
        let mismatch =
            |detail: String| Error::Signature(format!("{}: {}", self.signature(), detail));
        if params.len() != count + instance {
            return Err(mismatch(format!(
                "expected {} arguments{}, got {}",
                count + instance,
                if instance == 1 {
                    " including the instance"
                } else {
                    ""
                },
                params.len()
            )));
        }
        if instance == 1 && !params[0].reference {
            return Err(mismatch(format!(
                "the instance can't be passed as {}",
                params[0].name
            )));
        }
        for (i, check) in params[instance..].iter().enumerate() {
            let ty = unsafe { (api.il2cpp_method_get_param)(self.ptr, i as u32) };
            if !(check.matches)(self.type_info(ty)) {
                return Err(mismatch(format!(
                    "parameter {} is {}, not {}",
                    i,
                    self.type_name(ty),
                    check.name
                )));
            }
        }
        let ty = unsafe { (api.il2cpp_method_get_return_type)(self.ptr) };
        if !(ret.matches)(self.type_info(ty)) {
            return Err(mismatch(format!(
                "returns {}, not {}",
                self.type_name(ty),
                ret.name
            )));
        }
        Ok(())
    }

    /// Checks argument types `Args` (a tuple, with the instance first for
    /// instance methods) and return type `R` against the method's signature, as
    /// [`Method::hook`] and [`Method::call`] do.
    pub fn check_types<Args: MethodArgs, R: Il2CppValue>(&self) -> Result<()> {
        self.check(&Args::parameters(), ValueCheck::of::<R>())
    }

    /// Redirects calls of this method to `callback`, after checking its types
    /// against the method's signature. The callback gets the arguments (the
    /// instance first for instance methods) and an [`Original`](crate::typed::Original) to call the
    /// original code with.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{Il2Cpp, Object, Original};
    /// fn f(il2cpp: &'static Il2Cpp) -> hao_il2cpp_runtime::Result<()> {
    ///     let heal = il2cpp.class("Assembly-CSharp", "Game", "PlayerHealth")?.method("Heal", 2)?;
    ///     heal.hook(|this: Object, amount: f32, overheal: bool, original: Original<_, i32>| {
    ///         original.call((this, amount * 2.0, overheal))
    ///     })?;
    ///     Ok(())
    /// }
    /// ```
    ///
    /// A managed exception thrown by the original method passes through the
    /// callback to the game's handler. A Rust panic in the callback ends the
    /// process, as it can't unwind into the game's frames.
    pub fn hook<Args, R, F: HookCallback<Args, R>>(
        &self,
        callback: F,
    ) -> Result<crate::MethodHook> {
        let code = self.code()?;
        let signature = F::signature();
        self.check(&signature.parameters, signature.ret)?;
        let trampoline = code_address(F::trampoline())?;
        // SAFETY: `F::trampoline` takes the context for an `F`, and the check
        // above matched its signature to the method's.
        let (hook, _) = unsafe {
            install_with_state(code_address(code)?, callback, |hook| {
                hook.detour_trampoline(trampoline)
            })
        }?;
        tracing::debug!(method = %self.signature(), ?code, "hooked");
        Ok(crate::MethodHook(hook))
    }

    /// Calls the method's compiled code after checking the argument and return
    /// types. `args` is a tuple, with the instance first for instance methods.
    ///
    /// Managed exceptions thrown by the method unwind through the caller.
    pub fn call<Args: MethodArgs, R: Il2CppValue>(&self, args: Args) -> Result<R> {
        let code = self.code()?;
        self.check(&Args::parameters(), ValueCheck::of::<R>())?;
        Ok(unsafe { args.invoke(code, self.ptr) })
    }

    /// [`Method::call`] without the type check, for calls made often after
    /// [`Method::check_types`] has passed once.
    ///
    /// # Safety
    /// `Args` and `R` must pass [`Method::check_types`] for this method, and
    /// the method must have compiled code ([`Method::code`] is `Ok`).
    pub unsafe fn call_unchecked<Args: MethodArgs, R: Il2CppValue>(&self, args: Args) -> R {
        unsafe { args.invoke(self.method_pointer(), self.ptr) }
    }
}
