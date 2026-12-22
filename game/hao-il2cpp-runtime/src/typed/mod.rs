//! Typed values, hooks and calls, checked against the game's method signatures.

mod element_type;
mod generic;
mod hook;
mod method;
mod values;
mod void_block;

pub use element_type::{element, ElementType};
#[cfg(target_arch = "x86_64")]
pub use generic::{GenericHookMeta, GenericParam, ParamSlot};
#[cfg(all(target_arch = "x86_64", not(windows)))]
use hook::callback;
pub(crate) use hook::code_address;
use hook::register;
pub use hook::{HookCallback, MethodArgs, Original, Signature, ValueCheck};
pub use values::{Il2CppString, Il2CppValue, Object, Parameter, SystemType, TypeInfo};
pub use void_block::VoidBlockHook;
