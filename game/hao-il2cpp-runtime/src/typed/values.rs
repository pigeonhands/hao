//! The Rust types that stand for managed values, and how each is matched
//! against a managed type.

use std::ffi::c_void;

use super::element;
use crate::{Il2Cpp, Ptr, Result};

/// The managed type of a parameter or return value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct TypeInfo {
    /// The `Il2CppTypeEnum` value. For enums, the element type of the underlying integer.
    pub element: i32,
    /// Whether values are passed by value as a struct (including enums and
    /// generic structs like `Nullable<int>`), not as an object pointer.
    pub value_type: bool,
    /// Whether the type is an enum; [`TypeInfo::element`] is then its underlying integer type.
    pub is_enum: bool,
    /// Whether this is a `ref`/`out`/`in` parameter, passed as a pointer.
    pub byref: bool,
    /// The class's namespace, e.g. `UnityEngine`; empty for primitives without a class.
    pub namespace: &'static str,
    /// The class's name, e.g. `Vector3`; empty for primitives without a class.
    pub name: &'static str,
}

impl TypeInfo {
    /// Whether this is the value type `namespace.name`, passed by value. For
    /// [`Il2CppValue`] impls of `#[repr(C)]` structs mirroring a managed struct.
    pub fn is_value_type(&self, namespace: &str, name: &str) -> bool {
        !self.byref
            && self.value_type
            && !self.is_enum
            && self.namespace == namespace
            && self.name == name
    }
}

/// A method parameter's name and managed type name, from [`Method::parameters`](crate::Method::parameters).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Parameter {
    /// The declared name, e.g. `amount` (often `arg0` in release builds).
    pub name: String,
    /// The managed type name, e.g. `System.Single`.
    pub type_name: String,
}

/// A managed object reference (`Il2CppObject*`), possibly null.
///
/// One comes from the runtime (a hook argument, a call's return, a new
/// object) or, for an address from elsewhere, from [`Object::from_ptr`]:
/// safe calls take the reference for what it says it is.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Object(pub(crate) Ptr);

unsafe impl Send for Object {}
unsafe impl Sync for Object {}

impl Object {
    /// The null reference.
    pub const NULL: Object = Object(std::ptr::null_mut());

    /// The object at `address` (an `Il2CppObject*`).
    ///
    /// # Safety
    /// `address` must be null or the address of a live managed object, which
    /// the collector keeps alive for as long as the reference is used.
    pub const unsafe fn from_ptr(address: Ptr) -> Self {
        Self(address)
    }

    /// Whether this is the null reference.
    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }

    /// The `Il2CppObject*`, to pass to raw [`Api`](crate::Api) functions.
    pub fn as_ptr(&self) -> Ptr {
        self.0
    }
}

/// A managed string (`Il2CppString*`), possibly null.
///
/// One comes from the runtime ([`Il2Cpp::string`], a hook argument, a call's
/// return) or, for an object known to be a string, from
/// [`Il2CppString::from_object`]: [`to_rust`](Il2CppString::to_rust) reads
/// the object as a string without checking, so any object won't do.
///
/// ```compile_fail,E0423
/// use hao_il2cpp_runtime::{Il2CppString, Object};
///
/// fn read(object: Object) -> Option<String> {
///     Il2CppString(object).to_rust()
/// }
/// ```
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Il2CppString(pub(crate) Object);

impl Il2CppString {
    /// The null reference.
    pub const NULL: Il2CppString = Il2CppString(Object::NULL);

    /// `object` as the string it is.
    ///
    /// # Safety
    /// `object` must be null or a `System.String`.
    pub const unsafe fn from_object(object: Object) -> Self {
        Self(object)
    }

    /// The string as an object, e.g. for
    /// [`Field::write_object`](crate::Field::write_object).
    pub const fn as_object(&self) -> Object {
        self.0
    }

    /// A new managed string holding `value`; see [`Il2Cpp::string`].
    pub fn new(il2cpp: &Il2Cpp, value: &str) -> Result<Self> {
        il2cpp.string(value)
    }

    /// Whether this is a null string reference.
    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }

    /// The string's contents, or `None` for null.
    pub fn to_rust(&self) -> Option<String> {
        let il2cpp = Il2Cpp::get()?;
        // SAFETY: the object is null or a string: the runtime said so, or the
        // caller of `from_object` did.
        unsafe { il2cpp.read_string(self.0) }
    }
}

/// A managed `System.Type` reference (`typeof(T)`), possibly null; see
/// [`Class::type_object`](crate::Class::type_object).
///
/// Only matches parameters declared as `System.Type`, so an overload taking a
/// `Type` is told apart from one taking a `string` or another class. One comes
/// from the runtime (a hook argument, a call's return) or, for an object known
/// to be a `System.Type`, from [`SystemType::from_object`]:
///
/// ```
/// use hao_il2cpp_runtime::{Class, SystemType};
///
/// fn type_of(class: &Class) -> SystemType {
///     // SAFETY: `type_object` gives the class's `System.Type`.
///     unsafe { SystemType::from_object(class.type_object()) }
/// }
/// ```
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SystemType(pub(crate) Object);

impl SystemType {
    /// The null reference.
    pub const NULL: SystemType = SystemType(Object::NULL);

    /// `object` as the `System.Type` it is.
    ///
    /// # Safety
    /// `object` must be null or a `System.Type`.
    pub const unsafe fn from_object(object: Object) -> Self {
        Self(object)
    }

    /// The type as an object, e.g. to call its methods with
    /// [`Method::invoke_values`](crate::Method::invoke_values).
    pub const fn as_object(&self) -> Object {
        self.0
    }

    /// Whether this is a null reference.
    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }
}

/// A Rust type that has the same representation as some managed types when
/// passed to and from compiled Il2Cpp code.
///
/// # Safety
/// `matches` may only accept managed types whose values are passed exactly like `Self`.
pub unsafe trait Il2CppValue: Copy + 'static {
    /// Whether values of the managed type `ty` are passed exactly like `Self`.
    fn matches(ty: TypeInfo) -> bool;

    /// The name shown for this type in signature-mismatch errors.
    fn describe() -> &'static str {
        std::any::type_name::<Self>()
    }

    /// Whether this is a pointer to an object, so it can be the instance (`this`).
    fn is_reference() -> bool {
        false
    }
}

macro_rules! primitive {
    ($($t:ty => [$($e:ident),+];)*) => {$(
        unsafe impl Il2CppValue for $t {
            fn matches(ty: TypeInfo) -> bool {
                !ty.byref && [$(element::$e),+].contains(&ty.element)
            }
        }
    )*};
}

primitive! {
    () => [VOID];
    bool => [BOOLEAN];
    u16 => [CHAR, U2];
    i8 => [I1];
    u8 => [U1];
    i16 => [I2];
    i32 => [I4];
    u32 => [U4];
    i64 => [I8];
    u64 => [U8];
    f32 => [R4];
    f64 => [R8];
    isize => [I];
    usize => [U];
}

/// Any reference type but `string`, which [`Il2CppString`] matches; keeping
/// them apart picks the right one of `M(string)` and `M(Type)` overloads.
unsafe impl Il2CppValue for Object {
    fn is_reference() -> bool {
        true
    }

    fn matches(ty: TypeInfo) -> bool {
        !ty.byref
            && !ty.value_type
            && [
                element::CLASS,
                element::OBJECT,
                element::SZARRAY,
                element::ARRAY,
                element::GENERICINST,
                element::VAR,
                element::MVAR,
            ]
            .contains(&ty.element)
    }
}

unsafe impl Il2CppValue for Il2CppString {
    fn is_reference() -> bool {
        true
    }

    fn matches(ty: TypeInfo) -> bool {
        !ty.byref && ty.element == element::STRING
    }
}

unsafe impl Il2CppValue for SystemType {
    fn is_reference() -> bool {
        true
    }

    fn matches(ty: TypeInfo) -> bool {
        !ty.byref && ty.element == element::CLASS && ty.namespace == "System" && ty.name == "Type"
    }
}

/// `ref`/`out` parameters and pointers.
unsafe impl Il2CppValue for *mut c_void {
    fn is_reference() -> bool {
        true
    }

    fn matches(ty: TypeInfo) -> bool {
        ty.byref || ty.element == element::PTR
    }
}
