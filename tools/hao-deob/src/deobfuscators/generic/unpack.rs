//! The `unpack` leaf: whole-assembly packer/compressor unpacking.

use hao::Module;

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::compressor;
use crate::pipeline::{Progress, ProgressEvent};
use crate::Result;

/// Undoes a whole-assembly compressor/packer: if `module` is a loader stub,
/// replaces it with the recovered inner module ([`compressor::unpack_all`]). A
/// no-op on an unpacked module.
pub struct Unpack;

impl Deobfuscator for Unpack {
    fn name(&self) -> &str {
        "unpack"
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        let layers = compressor::unpack_all(module)?;
        if layers > 0 {
            progress.event(&ProgressEvent::AssemblyUnpacked { layers });
        }
        Ok(layers > 0)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}
