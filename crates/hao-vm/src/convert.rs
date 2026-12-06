//! Turning Rust values into VM [`Value`]s, so a method of a loaded module can be
//! run with ordinary Rust data as its arguments.
//!
//! [`IntoVmValue`] converts a scalar, string or pre-built [`Value`]. The
//! [`vm_object!`](crate::vm_object) macro declares a Rust struct mirroring a
//! .NET type's fields and derives [`IntoVmObject`], which — given the loaded
//! [`Module`](hao::Module) — resolves the .NET type by name and builds a
//! [`Value::Object`] with each field set by name. The .NET type is resolved only
//! when the object is converted for use as an argument, so the same struct works
//! against any module that defines a matching type.

use hao::Module;

use crate::Value;

/// A Rust value that maps to a single VM [`Value`] (a method argument or an
/// object field): integers, `bool`, floats, strings, or a pre-built `Value`.
pub trait IntoVmValue {
    /// The VM value for `self`.
    fn into_vm_value(self) -> Value;
}

/// A Rust struct that maps to a VM object of a named .NET type. Implemented by
/// the [`vm_object!`](crate::vm_object) macro; the `module` resolves the type.
pub trait IntoVmObject {
    /// Builds the [`Value::Object`] for `self`, resolving its .NET type and
    /// fields in `module`. Returns `None` if the module has no matching type or
    /// field.
    fn into_vm_object(self, module: &Module) -> Option<Value>;
}

/// A pre-built `Value` passes through unchanged (lets a `vm_object!` field hold a
/// nested object, array or other value you built yourself).
impl IntoVmValue for Value {
    fn into_vm_value(self) -> Value {
        self
    }
}

macro_rules! impl_into_vm_value {
    ($($t:ty => |$s:ident| $body:expr;)*) => {
        $(
            impl IntoVmValue for $t {
                fn into_vm_value(self) -> Value {
                    let $s = self;
                    $body
                }
            }
        )*
    };
}

impl_into_vm_value! {
    i8  => |v| Value::I32(v as i32);
    u8  => |v| Value::I32(v as i32);
    i16 => |v| Value::I32(v as i32);
    u16 => |v| Value::I32(v as i32);
    i32 => |v| Value::I32(v);
    u32 => |v| Value::I32(v as i32);
    i64 => |v| Value::I64(v);
    u64 => |v| Value::I64(v as i64);
    bool => |v| Value::I32(v as i32);
    char => |v| Value::I32(v as i32);
    f32 => |v| Value::F64(v as f64);
    f64 => |v| Value::F64(v);
    String => |v| Value::Str(v);
    &str => |v| Value::Str(v.to_owned());
}

/// Declares Rust structs that mirror .NET types and can be passed to the VM as
/// object arguments. Each `class` block generates a struct with `pub` fields and
/// an [`IntoVmObject`] impl that, given the loaded [`Module`](hao::Module),
/// resolves the .NET type by full name — the struct's name by default, or an
/// explicit `= "Namespace.Type"` — and sets each field by name.
///
/// ```
/// use hao_vm::{vm_object, IntoVmObject};
///
/// vm_object! {
///     /// A player entity.
///     pub class Player = "Game.Player" {
///         Health: i32,
///         Name: String,
///     }
///     class Weapon {
///         Damage: i32,
///     }
/// }
///
/// fn build(module: &hao::Module) -> Option<hao_vm::Value> {
///     let p = Player { Health: 100, Name: "hero".into() };
///     p.into_vm_object(module) // resolves `Game.Player` in `module`
/// }
/// ```
///
/// Field types implement [`IntoVmValue`] (integers, `bool`, floats, strings, or a
/// pre-built [`Value`] for nesting).
#[macro_export]
macro_rules! vm_object {
    (
        $(
            $(#[$meta:meta])*
            $vis:vis class $name:ident $(= $net:literal)? {
                $( $(#[$fmeta:meta])* $field:ident : $fty:ty ),* $(,)?
            }
        )*
    ) => {
        $(
            $(#[$meta])*
            #[allow(non_snake_case)]
            $vis struct $name {
                $( $(#[$fmeta])* pub $field: $fty, )*
            }

            impl $crate::IntoVmObject for $name {
                fn into_vm_object(self, module: &::hao::Module) -> ::core::option::Option<$crate::Value> {
                    // The .NET full name: the explicit `= "..."`, else the struct name.
                    let net_name = $crate::vm_object!(@net_name $name $(= $net)?);
                    let ty = module.find_type_by_full_name(net_name)?;
                    let builder = $crate::ObjectBuilder::new(ty);
                    $(
                        let builder = builder.field_named(
                            ::core::stringify!($field),
                            $crate::IntoVmValue::into_vm_value(self.$field),
                        )?;
                    )*
                    ::core::option::Option::Some(builder.build())
                }
            }
        )*
    };
    (@net_name $name:ident = $net:literal) => { $net };
    (@net_name $name:ident) => { ::core::stringify!($name) };
}
