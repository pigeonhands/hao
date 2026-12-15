//! Protector-agnostic static deobfuscation passes, shared by the per-protector
//! strategies (ConfuserEx, hao-obf): constant/string decryption and control-flow
//! unflattening.

pub mod compressor;
pub mod constants;
pub mod control_flow;
pub mod deadcode;
pub mod proxies;
pub mod rename;
pub mod vm;
/// The devirtualizer's own reverse-engineered model of hao-obf's VM bytecode
/// format and keystream — kept independent of `hao-obf` (no Cargo dep).
mod vm_isa;

use crate::prelude::*;

/// Runs the static passes over every method of `module`: constant/string
/// decryption (turning decrypter calls back into literals) first, then per-method
/// control-flow unflattening, reporting counts through `progress`. Shared by the
/// per-protector strategies; the generic engine cleanup in the pipeline runs after.
pub fn run(module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
    let mut changed = false;
    // Undo the whole-assembly packer first: if this is a compressor loader stub,
    // replace it with the recovered inner module so every pass below sees the
    // real assembly. A no-op on an unpacked module.
    let layers = compressor::unpack_all(module)?;
    if layers > 0 {
        changed = true;
        progress.event(&ProgressEvent::AssemblyUnpacked { layers });
    }
    // Devirtualize the VM protection next, on the pristine (unpacked) `HaoVm`
    // cctor — before the constant/control-flow passes below can rewrite it — so
    // each stub holds real CIL again. A no-op when no `HaoVm` is present. The
    // now-dead `HaoVm` type is dropped by the hao-obf scaffolding cleanup.
    let devirtualized = vm::devirtualize(module)?;
    if devirtualized > 0 {
        changed = true;
        progress.event(&ProgressEvent::MethodsDevirtualized {
            count: devirtualized,
        });
    }
    let decrypted = constants::decrypt(module);
    if decrypted > 0 {
        changed = true;
        progress.event(&ProgressEvent::StringsDecrypted { count: decrypted });
    }
    // Clean up first: decryption turns opaque-field guards into `ldc K; brtrue`,
    // which the engine folds to straight-line code. A guard prefix on a proxy
    // body otherwise hides the thin-forwarder shape, so simplify *before*
    // inlining forwarders.
    changed |= crate::pipeline::simplify_methods(module);
    // Redirect reference-proxy forwarders back to their direct calls.
    changed |= proxies::inline_forwarders(module) > 0;
    let mut unflattened = 0usize;
    for method in module.all_methods() {
        let did = method
            .edit_body(|body| {
                let mut blocks = Blocks::from_body(body);
                if control_flow::unflatten(&mut blocks) {
                    cflow::simplify(&mut blocks);
                    *body = blocks.to_body();
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
        if did {
            unflattened += 1;
        }
    }
    if unflattened > 0 {
        changed = true;
        progress.event(&ProgressEvent::MethodsUnflattened { count: unflattened });
    }
    // Drop any non-visible helper types the passes above stranded (decrypter
    // types, forwarder holders, …). Conservative: only unreachable, non-visible
    // types go — see [`deadcode`].
    changed |= deadcode::remove_unreachable_types(module) > 0;
    Ok(changed)
}
