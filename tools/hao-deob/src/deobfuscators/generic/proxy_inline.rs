//! The `proxy-inline` leaf: reference-proxy forwarder inlining.

use hao::Module;

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::proxies;
use crate::pipeline::Progress;
use crate::Result;

/// Redirects reference-proxy forwarders back to their direct calls
/// ([`proxies::inline_forwarders`]).
pub struct ProxyInline;

impl Deobfuscator for ProxyInline {
    fn name(&self) -> &str {
        "proxy-inline"
    }

    fn deobfuscate(&mut self, module: &mut Module, _progress: &mut dyn Progress) -> Result<bool> {
        Ok(proxies::inline_forwarders(module) > 0)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}
