//! The `unpack` leaf: whole-assembly packer/compressor unpacking.

use hao::Module;

use crate::deobfuscators::{BlockInputs, Deobfuscator, RunOptions};
use crate::engine::compressor;
use crate::pipeline::{Progress, ProgressEvent};
use crate::Result;

/// Undoes a whole-assembly compressor/packer: if `module` is a loader stub,
/// replaces it with the recovered inner module
/// ([`compressor::unpack_all_with_limit`]). A no-op on an unpacked module. A
/// stub whose payload can't be recovered is reported as a
/// [`UNREADABLE_PAYLOAD_EVENT`] and left as it is.
pub struct Unpack {
    max_inflated_bytes: usize,
}

/// The [`ProgressEvent::Custom`] kind reported for a loader stub whose
/// payload could not be recovered.
pub const UNREADABLE_PAYLOAD_EVENT: &str = "unpack-unreadable-payload";

impl Unpack {
    /// An unpacker that refuses a payload inflating past
    /// [`compressor::DEFAULT_MAX_INFLATED_BYTES`].
    pub fn new() -> Self {
        Self::with_max_inflated_bytes(compressor::DEFAULT_MAX_INFLATED_BYTES)
    }

    /// An unpacker that refuses a payload inflating past `max_inflated_bytes`.
    pub fn with_max_inflated_bytes(max_inflated_bytes: usize) -> Self {
        Self { max_inflated_bytes }
    }
}

impl Default for Unpack {
    fn default() -> Self {
        Self::new()
    }
}

impl Deobfuscator for Unpack {
    fn name(&self) -> &str {
        "unpack"
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        self.unpack(module, self.max_inflated_bytes, progress)
    }

    /// Unpacks under the run's limit, when it sets one, instead of this
    /// unpacker's own.
    fn deobfuscate_with_options(
        &mut self,
        module: &mut Module,
        options: &RunOptions,
        progress: &mut dyn Progress,
    ) -> Result<bool> {
        let limit = options
            .max_inflated_bytes
            .unwrap_or(self.max_inflated_bytes);
        self.unpack(module, limit, progress)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}

impl Unpack {
    fn unpack(
        &self,
        module: &mut Module,
        max_inflated_bytes: usize,
        progress: &mut dyn Progress,
    ) -> Result<bool> {
        let report = compressor::unpack_all_with_limit(module, max_inflated_bytes);
        if let Some(reason) = &report.unreadable {
            progress.event(&ProgressEvent::custom(
                UNREADABLE_PAYLOAD_EVENT,
                format!("loader stub left packed: {reason}"),
                1usize,
            ));
        }
        if report.layers > 0 {
            progress.event(&ProgressEvent::AssemblyUnpacked {
                layers: report.layers,
            });
        }
        Ok(report.layers > 0)
    }
}
