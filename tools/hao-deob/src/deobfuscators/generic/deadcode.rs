//! The `deadcode` leaf: unreachable non-visible type removal.

use hao::Module;

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::deadcode;
use crate::pipeline::Progress;
use crate::Result;

/// Drops non-visible helper types the other passes stranded (decrypter types,
/// forwarder holders, the dead `HaoVm` interpreter). Conservative: only
/// unreachable, non-visible types go ([`deadcode::remove_unreachable_types`]).
pub struct DeadCode;

impl Deobfuscator for DeadCode {
    fn name(&self) -> &str {
        "deadcode"
    }

    fn deobfuscate(&mut self, module: &mut Module, _progress: &mut dyn Progress) -> Result<bool> {
        Ok(deadcode::remove_unreachable_types(module) > 0)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}
