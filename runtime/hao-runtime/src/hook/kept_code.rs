//! Keeping the code of a method that is hooked by its address.
//!
//! [`Runtime::hook_method`] keeps the code of the method it hooks. A hook
//! made with another library, at an address, stops running once tiered
//! compilation replaces the code: [`Runtime::keep_compiled_code`] is the same
//! protection for it.

use super::{recompilation, KeepCode, TargetLookup};
use crate::{coreclr::CoreClr, Error, Result, Runtime};

/// Holds a method to the code it has, from
/// [`Runtime::keep_compiled_code`]. Dropping it lets the runtime recompile
/// the method again; keep it for as long as something is patched into the
/// code.
#[must_use = "the method is recompiled again once this is dropped"]
#[derive(Debug)]
pub struct KeptCode {
    /// `None` for a runtime that never replaces a method's code.
    _keep_code: Option<KeepCode>,
}

impl Runtime {
    /// Keeps the runtime from replacing the compiled code of the method that
    /// `code` is an address in, for as long as the returned value lives.
    ///
    /// With tiered compilation .NET compiles a method that is called often
    /// again and moves its callers to the new code, and a hook patched into
    /// the old one stops running, without a word. This refuses that
    /// recompilation, so the method keeps its unoptimized code (or its
    /// precompiled code) meanwhile, the way it does under
    /// [`hook_method`](Self::hook_method). On Mono, which compiles a method
    /// once, there is nothing to keep and this does nothing.
    ///
    /// The address may be of code that was replaced before this was called.
    /// Look it up again afterwards: from then on it stays.
    ///
    /// ```no_run
    /// use hao_runtime::{hook::KeptCode, jit, Runtime};
    ///
    /// /// The address to hook `Game.Player::Heal` at, and what keeps it in use.
    /// fn code_to_hook(
    ///     runtime: &Runtime,
    /// ) -> Result<(usize, KeptCode), Box<dyn std::error::Error>> {
    ///     let entry = runtime.method_pointer("Game", "Game.Player", "Heal")? as usize;
    ///     // SAFETY: a method's entry point.
    ///     let code = || unsafe { jit::resolve_jit_body(entry) };
    ///     let kept = runtime.keep_compiled_code(code()?)?;
    ///     Ok((code()?, kept))
    /// }
    /// ```
    ///
    /// # Errors
    /// When `code` is not in a method's compiled code (a stub in front of a
    /// method is not), and when recompilation can't be refused: that works by
    /// hooking the JIT, whose interface is known for .NET 8 to 10.
    pub fn keep_compiled_code(&self, code: usize) -> Result<KeptCode> {
        let Some(clr) = self.0.as_coreclr() else {
            return Ok(KeptCode { _keep_code: None });
        };
        let keep = || -> Result<KeptCode> {
            // Starts watching the JIT.
            TargetLookup::get(clr.hook_targets(), clr)?;
            recompilation::check_watching()?;
            let method = method_of_code(clr, code)?;
            Ok(KeptCode {
                _keep_code: Some(KeepCode::of(method)),
            })
        };
        // From inside a hook: assemblies are loaded, and a recompilation may
        // be waited for.
        if crate::gc_mode::is_cooperative() {
            self.in_gc_safe_region(keep)?
        } else {
            keep()
        }
    }
}

/// The handle of the method that `code` is an address in the compiled code
/// of.
pub(crate) fn method_of_code(clr: &CoreClr, code: usize) -> Result<usize> {
    // What the runtime names the frames of a stack trace with. It knows
    // precompiled code too.
    let from_code = clr.method_pointer(
        "System.Private.CoreLib",
        "System.Diagnostics.StackFrame",
        "GetMethodDescFromNativeIP",
    );
    let method = match from_code {
        Ok(from_code) => clr.try_call(from_code as usize, &[code as u64])? as usize,
        Err(error) => {
            tracing::debug!("a method is told by its code's header: {error}");
            // SAFETY: the reads are checked.
            unsafe { crate::jit_code_header::method_of_jit_compiled_code(code) }.unwrap_or(0)
        }
    };
    if method == 0 {
        return Err(Error::NotFound(format!(
            "a method with compiled code at {code:#x}"
        )));
    }
    Ok(method)
}
