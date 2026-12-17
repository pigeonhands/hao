//! Derives for *registries* — enums that name the types (and, later, methods) of
//! one .NET assembly. hao's built-in BCL catalog (`WellKnown`/`SystemType`/…) is
//! one registry; a user can derive their own for a custom DLL.

mod field_derive;
pub(crate) mod method_derive;
mod namespace_derive;
mod type_derive;

pub(crate) use field_derive::expand as expand_field_registry;
pub(crate) use method_derive::expand as expand_method_registry;
pub(crate) use namespace_derive::expand as expand_namespace_registry;
pub(crate) use type_derive::expand as expand_type_registry;
