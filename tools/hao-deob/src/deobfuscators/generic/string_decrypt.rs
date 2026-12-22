//! The `string-decrypt` leaf: constant/string decryption.

use hao::dotnet::entries::TypeDef;
use hao::Module;

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::constants;
use crate::pipeline::{Progress, ProgressEvent};
use crate::Result;

/// Folds constant/string decrypter calls back to literals by executing the
/// decrypter over its literal arguments ([`constants::decrypt`]).
pub struct StringDecrypt;

impl Deobfuscator for StringDecrypt {
    fn name(&self) -> &str {
        "string-decrypt"
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        let count = constants::decrypt(module);
        if count > 0 {
            progress.event(&ProgressEvent::StringsDecrypted { count });
        }
        Ok(count > 0)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}

/// [`StringDecrypt`] for a known protector: the statics of the types
/// `protector_type` accepts (its injected scaffolding) are folded even when
/// public ([`constants::decrypt_trusting`]). Named `string-decrypt-trusting`.
pub struct StringDecryptTrusting {
    /// Whether a type is the protector's own injected scaffolding.
    pub protector_type: fn(&TypeDef) -> bool,
}

impl Deobfuscator for StringDecryptTrusting {
    fn name(&self) -> &str {
        "string-decrypt-trusting"
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        let count = constants::decrypt_trusting(module, self.protector_type);
        if count > 0 {
            progress.event(&ProgressEvent::StringsDecrypted { count });
        }
        Ok(count > 0)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}
