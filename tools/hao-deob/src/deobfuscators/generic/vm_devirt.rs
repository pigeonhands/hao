//! The `vm-devirt` leaf: VM devirtualization.

use hao::Module;

use crate::deobfuscators::{BlockInputs, Deobfuscator};
use crate::engine::names::method_full_name;
use crate::engine::vm;
use crate::pipeline::{Detection, Progress, ProgressEvent};
use crate::Result;

/// Restores the original CIL of every method a VM protection virtualized, lifting
/// each stub out of the interpreter ([`vm::devirtualize`]), then drops the now-dead
/// interpreter type.
///
/// Recognition is **structural** ([`vm::present`]): a static class with a
/// `(int32, object[]) -> object` dispatch method and a `.cctor` whose tables
/// recover by shape — no dependency on the `HaoVm`/`Code`/… names — so this fires
/// on a renamed hao-obf build, or any other obfuscator's stack VM with the same
/// bytecode format. A no-op when no such interpreter is present.
///
/// Because it detects and cleans up on its own, it runs as a stand-alone pipeline
/// built-in rather than only inside a protector's engine, so a VM-shaped module is
/// devirtualized even when no protector marker is recognized.
pub struct VmDevirt;

impl Deobfuscator for VmDevirt {
    fn name(&self) -> &str {
        "vm-devirt"
    }

    fn detect(&self, module: &Module) -> Detection {
        if vm::present(module) {
            Detection::Certain
        } else {
            Detection::NotDetected
        }
    }

    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        let report = vm::devirtualize_reporting(module);
        for (method, why) in &report.skipped {
            let name = method_full_name(method);
            progress.event(&ProgressEvent::custom(
                vm::SKIPPED_METHOD_EVENT,
                format!("left {name} virtualized: {why}"),
                1usize,
            ));
        }
        let count = report.lifted;
        if count == 0 {
            return Ok(false);
        }
        progress.event(&ProgressEvent::MethodsDevirtualized { count });
        // Once every stub runs real CIL the interpreter is unreferenced: drop it
        // (by identity, so a `public` interpreter goes too), leaving the module
        // clean even when no protector cleanup runs.
        if let Some(interpreter) = &report.interpreter {
            vm::remove_interpreter_type(module, interpreter);
        }
        Ok(true)
    }

    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}
