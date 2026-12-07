//! Protector-agnostic static deobfuscation passes, shared by the per-protector
//! strategies (ConfuserEx, hao-obf): constant/string decryption and control-flow
//! unflattening.

pub mod constants;
pub mod control_flow;

use crate::prelude::*;

/// Runs the static passes over every method of `module`: constant/string
/// decryption (turning decrypter calls back into literals) first, then per-method
/// control-flow unflattening. Shared by the per-protector strategies; the generic
/// engine cleanup in the pipeline runs afterwards.
pub fn run(module: &mut Module) -> Result<()> {
    constants::decrypt(module);
    for method in module.all_methods() {
        method.edit_body(|body| {
            let mut blocks = Blocks::from_body(body);
            if control_flow::unflatten(&mut blocks) {
                cflow::simplify(&mut blocks);
                *body = blocks.to_body();
            }
        });
    }
    Ok(())
}
