//! What a method's compiled code takes and returns, argument by argument:
//! the entries of [`Method::native_signature`] with each one's name and what
//! the value is to managed code.
//!
//! The C type alone does not say how to show or build a value: a pointer is
//! an object, or the address of a variable somewhere else, and a byte is a
//! `bool` or a number. [`NativeKind`] says which.

use native::Type;

use super::element;
use crate::{Il2Cpp, Method, Ptr, Result};

/// What a value compiled code takes or returns is to managed code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeKind {
    /// No value: the return of a `void` method.
    Nothing,
    /// A `bool`, one byte that is 0 or 1.
    Boolean,
    /// An integer of the native type's width and sign: also a `char`, an
    /// enum (as its underlying integer), an `nint` and an `nuint`.
    Integer,
    /// A `float` or a `double`.
    Float,
    /// An address that is not an object's: a parameter passed by reference
    /// (`ref`, `out`, `in`), an unmanaged pointer, a function pointer, and
    /// `this` of a value type's method.
    Address,
    /// A managed object, or null: a string, an array, an instance of a class
    /// or an interface.
    Object,
    /// Any other value type, by value: a struct of its fields.
    Struct,
}

/// One argument of a method's compiled code: an entry of
/// [`Method::native_arguments`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeArgument {
    /// The parameter's declared name, or `this`.
    pub name: String,
    /// The C type it is passed as.
    pub native_type: Type,
    /// What the value is.
    pub kind: NativeKind,
}

/// What a method's compiled code returns: [`Method::native_return`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeReturn {
    /// The C type it is returned as, [`Type::Void`] for nothing.
    pub native_type: Type,
    /// What the value is.
    pub kind: NativeKind,
}

impl Il2Cpp {
    /// The C type a value of `il2cpp_type` is passed as, and what it is.
    ///
    /// # Safety
    /// `il2cpp_type` is a live `Il2CppType*` of this runtime.
    pub(super) unsafe fn native_type_and_kind(
        &self,
        il2cpp_type: Ptr,
    ) -> Result<(Type, NativeKind)> {
        let api = self.api();
        // SAFETY: by this function's contract. Null is an error here.
        let native_type = unsafe { self.native_type(il2cpp_type) }?;
        if unsafe { (api.il2cpp_type_is_byref)(il2cpp_type) } {
            return Ok((native_type, NativeKind::Address));
        }
        let kind = match unsafe { (api.il2cpp_type_get_type)(il2cpp_type) } {
            element::BOOLEAN => NativeKind::Boolean,
            element::PTR | element::FNPTR => NativeKind::Address,
            // An enum's element type is that of a struct; what it is passed
            // as tells the two apart.
            _ => match &native_type {
                Type::Void => NativeKind::Nothing,
                Type::F32 | Type::F64 => NativeKind::Float,
                Type::Struct(_) => NativeKind::Struct,
                Type::Pointer => NativeKind::Object,
                _ => NativeKind::Integer,
            },
        };
        Ok((native_type, kind))
    }
}

impl Method {
    /// The arguments of the method's compiled code, in order, each with its
    /// name, the C type it is passed as and what it is: `this` first for an
    /// instance method, then the declared parameters. The types are those of
    /// [`native_signature`](Self::native_signature), whose last argument, the
    /// trailing `MethodInfo*`, is not listed.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{Il2Cpp, NativeKind};
    /// fn f(il2cpp: &'static Il2Cpp) -> hao_il2cpp_runtime::Result<()> {
    ///     let heal = il2cpp.class("Assembly-CSharp", "Game", "PlayerHealth")?.method("Heal", 2)?;
    ///     for argument in heal.native_arguments()? {
    ///         let what = match argument.kind {
    ///             NativeKind::Object => "an object",
    ///             NativeKind::Address => "an address",
    ///             NativeKind::Struct => "a struct by value",
    ///             NativeKind::Boolean | NativeKind::Integer | NativeKind::Float => "a number",
    ///             NativeKind::Nothing => unreachable!("only a return is nothing"),
    ///         };
    ///         println!("{}: {what}, {} bytes", argument.name, argument.native_type.size());
    ///     }
    ///     Ok(())
    /// }
    /// ```
    ///
    /// `this` of a value type's method is [`NativeKind::Address`]: depending
    /// on the Unity version the compiled code takes the address of the value
    /// or of the object it is boxed in.
    ///
    /// [`Error::NoNativeLayout`](crate::Error::NoNativeLayout) names the
    /// first parameter that cannot be laid out.
    pub fn native_arguments(&self) -> Result<Vec<NativeArgument>> {
        let api = self.il2cpp.api();
        let mut arguments = Vec::new();
        if self.is_instance() {
            let class = unsafe { (api.il2cpp_method_get_class)(self.ptr) };
            let of_value_type =
                !class.is_null() && unsafe { (api.il2cpp_class_is_valuetype)(class) };
            arguments.push(NativeArgument {
                name: "this".to_owned(),
                native_type: Type::Pointer,
                kind: if of_value_type {
                    NativeKind::Address
                } else {
                    NativeKind::Object
                },
            });
        }
        for index in 0..self.parameter_count() {
            let parameter_type = unsafe { (api.il2cpp_method_get_param)(self.ptr, index) };
            // SAFETY: the method's own parameter type.
            let (native_type, kind) = unsafe { self.il2cpp.native_type_and_kind(parameter_type) }?;
            arguments.push(NativeArgument {
                name: self.parameter_name(index),
                native_type,
                kind,
            });
        }
        Ok(arguments)
    }

    /// What the method's compiled code returns: the C type and what the value
    /// is, [`NativeKind::Nothing`] for a `void` method. Whether it comes back
    /// through a hidden pointer is for
    /// [`native_signature`](Self::native_signature) to say.
    ///
    /// ```no_run
    /// use hao_il2cpp_runtime::{Il2Cpp, NativeKind};
    /// fn f(il2cpp: &'static Il2Cpp) -> hao_il2cpp_runtime::Result<()> {
    ///     let health = il2cpp.class("Assembly-CSharp", "Game", "PlayerHealth")?;
    ///     let returned = health.method("get_Owner", 0)?.native_return()?;
    ///     assert_eq!(returned.kind, NativeKind::Object);
    ///     Ok(())
    /// }
    /// ```
    pub fn native_return(&self) -> Result<NativeReturn> {
        let api = self.il2cpp.api();
        let return_type = unsafe { (api.il2cpp_method_get_return_type)(self.ptr) };
        // SAFETY: the method's own return type.
        let (native_type, kind) = unsafe { self.il2cpp.native_type_and_kind(return_type) }?;
        Ok(NativeReturn { native_type, kind })
    }
}
