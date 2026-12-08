//! Turning Rust values into VM [`Value`]s, so a method of a loaded module can be
//! run with ordinary Rust data as its arguments.
//!
//! [`IntoVmValue`] converts a scalar, string or pre-built [`Value`] for use as a
//! method argument. For objects, the VM consumes hao's general "bind to C#"
//! interface, [`hao::dotnet::bind`]: a [`DotnetObject`] describes itself as a
//! [`DotnetInstance`] (type name + field values), and [`into_vm`] materializes
//! that against a loaded [`Module`] into a [`Value::Object`] — resolving the
//! .NET type by name and building each field. Derive the binding with
//! `#[derive(hao::dotnet::bind::DotnetObject)]`; a blanket impl then gives every
//! `DotnetObject` an [`IntoVmObject`].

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
/// for every [`DotnetObject`] (derived with
/// `#[derive(hao::dotnet::bind::DotnetObject)]`); `module` resolves the type.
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
