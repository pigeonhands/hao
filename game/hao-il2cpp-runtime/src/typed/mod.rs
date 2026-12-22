//! Typed values, hooks and calls, checked against the game's method signatures.

mod element_type;
#[cfg(target_arch = "x86_64")]
mod generic;
mod hook;
mod method;
#[cfg(target_arch = "x86_64")]
mod native_layout;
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
pub use values::{Il2CppString, Il2CppValue, Object, Parameter, SystemType, TypeInfo};
pub use void_block::VoidBlockHook;
