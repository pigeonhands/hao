//! Typed values, hooks and calls, checked against the game's method signatures.

#[cfg(target_arch = "x86_64")]
mod by_ref_parameter;
mod element_type;
#[cfg(all(test, target_arch = "x86_64"))]
pub(crate) mod fake_metadata;
#[cfg(target_arch = "x86_64")]
mod field_values;
#[cfg(target_arch = "x86_64")]
mod generic;
mod hook;
#[cfg(target_arch = "x86_64")]
mod invoke_values;
mod method;
#[cfg(target_arch = "x86_64")]
mod native_arguments;
#[cfg(target_arch = "x86_64")]
mod native_layout;
#[cfg(target_arch = "x86_64")]
mod native_signature;
#[cfg(target_arch = "x86_64")]
mod native_value;
#[cfg(all(test, target_arch = "x86_64"))]
mod tests;
mod values;
mod void_block;

pub use element_type::{element, ElementType};
#[cfg(target_arch = "x86_64")]
pub use generic::{GenericHookMeta, GenericParam, ParamSlot};
pub(crate) use hook::code_address;
use hook::{hook_state, install_with_state};
pub use hook::{HookCallback, MethodArgs, Original, Signature, ValueCheck};
#[cfg(target_arch = "x86_64")]
pub use invoke_values::InvokeValue;
#[cfg(target_arch = "x86_64")]
pub use native_arguments::{NativeArgument, NativeKind, NativeReturn};
#[cfg(target_arch = "x86_64")]
pub use native_signature::{native_abi_flavor, ValueField, ValueLayout};
pub use values::{Il2CppString, Il2CppValue, Object, Parameter, SystemType, TypeInfo};
pub use void_block::VoidBlockHook;
