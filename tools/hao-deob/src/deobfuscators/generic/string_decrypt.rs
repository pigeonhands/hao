//! The `string-decrypt` leaf: constant/string decryption.

use hao::Module;

use crate::deobfuscators::Deobfuscator;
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
}
