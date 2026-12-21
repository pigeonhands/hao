//! The obfuscation passes.
//!
//! Each is a [`Protection`](crate::pipeline::Protection) that an
//! [`Obfuscator`](crate::Obfuscator) applies. They are independent and may be
//! enabled, configured or disabled individually; you can also add your own.

pub mod anti_debug;
pub mod anti_dump;
pub mod anti_ildasm;
pub mod anti_tamper;
pub mod arithmetic;
pub(crate) mod array_data;
#[cfg(feature = "body_encryption")]
pub mod body_encryption;
pub mod builtin;
#[cfg(feature = "compressor")]
pub mod compressor;
pub(crate) mod const_buffer;
pub mod constant_pool;
pub mod constants;
pub mod controlflow;
pub mod field_proxy;
#[cfg(feature = "integrity")]
pub mod integrity;
pub mod interleaved_mba;
pub mod mba;
pub mod metadata_tricks;
pub mod opaque;
pub mod opaque_field;
pub mod reference_proxy;
pub mod rename;
pub mod resources;
pub mod tamper;
pub(crate) mod trailer;
pub mod typescramble;
pub mod vm;

use hao::prelude::*;

/// Prepends `call method` to the module's static constructor
/// (`<Module>::.cctor`), creating the cctor if it does not exist, so `method`
/// runs at module load. `method` must be a static `void()` method.
pub(crate) fn inject_module_cctor_call(module: &mut Module, method: impl Into<MemberToken>) {
    let token = method.into();
    let Some(global) = module.global_type() else {
        return;
    };
    let existing = global
        .get()
        .methods
        .iter()
        .find(|m| m.get().is_cctor())
        .cloned();
    match existing {
        Some(cctor) => {
            let mut md = cctor.get_mut();
            if let Some(body) = md.body.as_mut() {
                body.insert(0, [Instruction::call(token)]);
            }
        }
        None => {
            let body = Emitter::build(move |e| {
                e.emit(Instruction::call(token));
                e.ret();
            });
            global.add_method(Method::new_cctor().with_body(body));
        }
    }
}
