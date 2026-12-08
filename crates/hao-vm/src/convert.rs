//! Turning Rust values into VM [`Value`]s, so a method of a loaded module can be
//! run with ordinary Rust data as its arguments.
//!
//! [`IntoVmValue`] converts a scalar, string or pre-built [`Value`] for use as a
//! method argument. For objects, the VM consumes hao's general "bind to C#"
//! interface, [`hao::dotnet::bind`]: a [`DotnetObject`] describes itself as a
//! [`DotnetInstance`] (type name + field values), and [`into_vm`] materializes
//! that against a loaded [`Module`] into a [`Value::Object`] — resolving the
//! .NET type by name and building each field. The [`vm_object!`](crate::vm_object)
//! macro (and, going forward, `#[derive(DotnetObject)]`) generates the
//! `DotnetObject` impl; a blanket impl then gives every `DotnetObject` an
//! [`IntoVmObject`].

use hao::dotnet::bind::{DotnetInstance, DotnetObject, DotnetValue};
use hao::dotnet::il::Const;
use hao::Module;

use crate::Value;

/// A Rust value that maps to a single VM [`Value`] (a method argument):
/// integers, `bool`, floats, strings, or a pre-built `Value`.
pub trait IntoVmValue {
    /// The VM value for `self`.
    fn into_vm_value(self) -> Value;
}

/// A Rust value that maps to a VM object of a named .NET type. Blanket-provided
/// for every [`DotnetObject`] (which `vm_object!` / `#[derive(DotnetObject)]`
/// implement); `module` resolves the type.
pub trait IntoVmObject {
    /// Builds the [`Value::Object`] for `self`, resolving its .NET type and
    /// fields in `module`. Returns `None` if the module has no matching type or
    /// field.
    fn into_vm_object(self, module: &Module) -> Option<Value>;
}

impl<T: DotnetObject> IntoVmObject for T {
    fn into_vm_object(self, module: &Module) -> Option<Value> {
        into_vm(DotnetValue::Object(self.dotnet_object()), module)
    }
}

/// Materializes a hao [`DotnetValue`] into a VM [`Value`] against `module`:
/// scalars map directly, an object resolves its .NET type by full name and sets
/// each field, and an array materializes elementwise. `None` if a named type or
/// field is missing from the module.
pub fn into_vm(value: DotnetValue, module: &Module) -> Option<Value> {
    Some(match value {
        DotnetValue::Const(c) => const_to_value(c),
        DotnetValue::Object(DotnetInstance { type_name, fields }) => {
            let ty = module.find_type_by_full_name(&type_name)?;
            let mut builder = crate::ObjectBuilder::new(ty);
            for (name, field) in fields {
                builder = builder.field_named(&name, into_vm(field, module)?)?;
            }
            builder.build()
        }
        DotnetValue::Array(items) => {
            let values = items
                .into_iter()
                .map(|v| into_vm(v, module))
                .collect::<Option<Vec<_>>>()?;
            Value::Array(std::rc::Rc::new(std::cell::RefCell::new(values)))
        }
    })
}

/// A hao [`Const`] as a VM [`Value`].
fn const_to_value(c: Const) -> Value {
    match c {
        Const::I4(v) => Value::I32(v),
        Const::I8(v) => Value::I64(v),
        Const::R4(v) => Value::F64(v as f64),
        Const::R8(v) => Value::F64(v),
        Const::Str(s) => Value::Str(s),
        Const::Null => Value::Null,
        Const::Bool(b) => Value::I32(b as i32),
        Const::Char(c) => Value::I32(c as i32),
    }
}

/// A pre-built `Value` passes through unchanged (lets a method argument be a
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
/// a [`DotnetObject`] impl that describes it by full name (the struct's name by
/// default, or an explicit `= "Namespace.Type"`) and field values — so a blanket
/// impl gives it [`IntoVmObject`], and [`into_vm`] resolves and builds it
/// against a loaded module.
///
/// Prefer `#[derive(DotnetObject)]` for new code; this macro is kept for
/// convenience.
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
/// }
///
/// fn build(module: &hao::Module) -> Option<hao_vm::Value> {
///     let p = Player { Health: 100, Name: "hero".into() };
///     p.into_vm_object(module) // resolves `Game.Player` in `module`
/// }
/// ```
///
/// Field types implement [`hao::dotnet::bind::IntoDotnetValue`] (integers,
/// `bool`, floats, strings, or a pre-built `DotnetValue` for nesting).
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

            impl ::hao::dotnet::bind::DotnetObject for $name {
                fn dotnet_object(self) -> ::hao::dotnet::bind::DotnetInstance {
                    ::hao::dotnet::bind::DotnetInstance {
                        type_name: ::core::convert::Into::into(
                            $crate::vm_object!(@net_name $name $(= $net)?),
                        ),
                        fields: ::std::vec![
                            $(
                                (
                                    ::core::convert::Into::into(::core::stringify!($field)),
                                    ::hao::dotnet::bind::IntoDotnetValue::into_dotnet_value(self.$field),
                                ),
                            )*
                        ],
                    }
                }
            }
        )*
    };
    (@net_name $name:ident = $net:literal) => { $net };
    (@net_name $name:ident) => { ::core::stringify!($name) };
}
