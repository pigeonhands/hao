//! Binding Rust values to .NET objects — the metadata-level "bind to C#"
//! interface.
//!
//! A [`DotnetObject`] maps a Rust value to a [`DotnetInstance`]: a .NET type's
//! full name plus its field values by name, each a [`DotnetValue`] (a scalar or
//! string via [`Const`], a nested object, or an array). This is purely
//! descriptive — `hao` has no runtime object model — so a consumer such as a
//! VM or a runtime resolves the type against a [`Module`](crate::Module) and
//! materializes the instance into its own representation. `#[derive(DotnetObject)]`
//! (in `hao-macros`) generates the impl from a struct's fields.
//!
//! The derive also emits [`DotnetType`] — the type's .NET name and field names as
//! associated consts, reachable without a value — which the IL macros use to
//! resolve a `bind(T)` argument's type and fields (see
//! [`managed_body!`](crate::managed_body) / [`dotnet_class!`](crate::dotnet_class)).
//!
//! # Example
//!
//! Describe a Rust value, then resolve its type against a module built with
//! `hao` (a module loaded via [`Module::from_path`](crate::Module::from_path)
//! works the same):
//!
//! ```
//! use hao::dotnet::bind::DotnetObject;
//! use hao::prelude::*;
//!
//! fn main() -> Result<(), hao::error::HaoError> {
//!     let mut module = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));
//!     let player_ty = hao::dotnet_class! { &mut module =>
//!         class "Game".Player {
//!             field Health: i32;
//!             field Name: string;
//!         }
//!     }?;
//!
//!     // A Rust struct bound to that .NET type.
//!     #[derive(DotnetObject)]
//!     #[dotnet(name = "Game.Player")]
//!     struct Player {
//!         #[dotnet(rename = "Health")]
//!         health: i32,
//!         #[dotnet(rename = "Name")]
//!         name: String,
//!     }
//!
//!     let obj = Player { health: 100, name: "hero".into() }.dotnet_object();
//!     assert_eq!(obj.type_name, player_ty.get().full_name()); // resolves in the module
//!     assert_eq!(obj.fields.len(), 2);
//!     Ok(())
//! }
//! ```
//!
//! The `hao-vm` `object_input` example shows the full round-trip: resolving the
//! instance against the module and running a method on the materialized object.

use crate::dotnet::il::Const;

/// Derives [`DotnetObject`] for a struct from its fields. `#[dotnet(name =
/// "Ns.Type")]` sets the .NET type name (default: the struct name);
/// `#[dotnet(rename = "F")]` on a field sets its .NET field name, and
/// `#[dotnet(crate = <path>)]` names another path to `hao` than `::hao`.
pub use hao_macros::DotnetObject;

/// A described .NET object: its type's full name and field values by name. A
/// consumer resolves `type_name` in a module and builds the real object.
#[derive(Debug, Clone, PartialEq)]
pub struct DotnetInstance {
    /// The .NET type's full name, e.g. `"Game.Player"`.
    pub type_name: String,
    /// Field values, by field name, in declaration order.
    pub fields: Vec<(String, DotnetValue)>,
}

/// A value bound to a .NET field or argument.
#[derive(Debug, Clone, PartialEq)]
pub enum DotnetValue {
    /// A scalar, string or null — see [`Const`].
    Const(Const),
    /// A nested object.
    Object(DotnetInstance),
    /// An array of values (all the same .NET element type).
    Array(Vec<DotnetValue>),
}

/// A Rust value that maps to a single .NET field/argument [`DotnetValue`]:
/// integers, `bool`, `char`, floats, strings, or a pre-built [`DotnetValue`]
/// (for nesting an object or array you built yourself).
pub trait IntoDotnetValue {
    /// The [`DotnetValue`] for `self`.
    fn into_dotnet_value(self) -> DotnetValue;
}

/// A Rust type that maps to a .NET object of a named class — the "bind to C#"
/// interface. Implemented by `#[derive(DotnetObject)]`.
pub trait DotnetObject {
    /// Describes `self` as a [`DotnetInstance`] (type name + field values).
    fn dotnet_object(self) -> DotnetInstance;
}

/// Type-level metadata for a [`DotnetObject`] binding: the bound .NET type's
/// full name and field names, available **without an instance**.
///
/// `#[derive(DotnetObject)]` emits this alongside the [`DotnetObject`] impl, so a
/// consumer can resolve the .NET type and its fields from the Rust type alone.
/// The IL macros use it: `managed_body!` / `dotnet_class!` resolve a `bind(T)`
/// argument's .NET type (`DOTNET_NAME`) and fields against a
/// [`Module`](crate::Module), letting a body read/write those fields or
/// `new` the object.
pub trait DotnetType {
    /// The bound .NET type's full name, e.g. `"Game.Player"`.
    const DOTNET_NAME: &'static str;
    /// The .NET field names, in declaration order.
    const DOTNET_FIELDS: &'static [&'static str];
}

/// A pre-built [`DotnetValue`] passes through unchanged, so a field can hold a
/// nested object or array directly.
impl IntoDotnetValue for DotnetValue {
    fn into_dotnet_value(self) -> DotnetValue {
        self
    }
}

/// A bound object is a field value too (lets a field be a nested
/// [`DotnetObject`] via `field.dotnet_object().into()` or an explicit wrap).
impl From<DotnetInstance> for DotnetValue {
    fn from(instance: DotnetInstance) -> Self {
        DotnetValue::Object(instance)
    }
}

macro_rules! into_dotnet_value {
    ($($t:ty => |$s:ident| $body:expr;)*) => {
        $(
            impl IntoDotnetValue for $t {
                fn into_dotnet_value(self) -> DotnetValue {
                    let $s = self;
                    DotnetValue::Const($body)
                }
            }
        )*
    };
}

into_dotnet_value! {
    i8  => |v| Const::I4(v as i32);
    u8  => |v| Const::I4(v as i32);
    i16 => |v| Const::I4(v as i32);
    u16 => |v| Const::I4(v as i32);
    i32 => |v| Const::I4(v);
    u32 => |v| Const::I4(v as i32);
    i64 => |v| Const::I8(v);
    u64 => |v| Const::I8(v as i64);
    bool => |v| Const::Bool(v);
    char => |v| Const::Char(v as u16);
    f32 => |v| Const::R4(v);
    f64 => |v| Const::R8(v);
    String => |v| Const::Str(v);
    &str => |v| Const::Str(v.to_owned());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalars_map_to_consts() {
        assert_eq!(7i32.into_dotnet_value(), DotnetValue::Const(Const::I4(7)));
        assert_eq!(7u8.into_dotnet_value(), DotnetValue::Const(Const::I4(7)));
        assert_eq!(9i64.into_dotnet_value(), DotnetValue::Const(Const::I8(9)));
        assert_eq!(
            true.into_dotnet_value(),
            DotnetValue::Const(Const::Bool(true))
        );
        assert_eq!(
            "hi".into_dotnet_value(),
            DotnetValue::Const(Const::Str("hi".into()))
        );
    }

    #[test]
    fn derive_emits_type_level_schema() {
        // The derive also emits `DotnetType`, so the .NET type name and field
        // names are reachable from the type alone — no instance required.
        #[derive(DotnetObject)]
        #[dotnet(name = "Game.Player")]
        struct Player {
            #[dotnet(rename = "Health")]
            health: i32,
            #[dotnet(rename = "Name")]
            name: String,
        }
        assert_eq!(<Player as DotnetType>::DOTNET_NAME, "Game.Player");
        assert_eq!(<Player as DotnetType>::DOTNET_FIELDS, &["Health", "Name"]);
    }

    #[test]
    fn instance_describes_type_and_fields() {
        // What a `#[derive(DotnetObject)]` for `Player { Health: i32, Name: String }`
        // would produce.
        struct Player {
            health: i32,
            name: String,
        }
        impl DotnetObject for Player {
            fn dotnet_object(self) -> DotnetInstance {
                DotnetInstance {
                    type_name: "Game.Player".into(),
                    fields: vec![
                        ("Health".into(), self.health.into_dotnet_value()),
                        ("Name".into(), self.name.into_dotnet_value()),
                    ],
                }
            }
        }

        let desc = Player {
            health: 100,
            name: "hero".into(),
        }
        .dotnet_object();
        assert_eq!(desc.type_name, "Game.Player");
        assert_eq!(desc.fields.len(), 2);
        assert_eq!(
            desc.fields[0],
            ("Health".into(), DotnetValue::Const(Const::I4(100)))
        );
    }
}
