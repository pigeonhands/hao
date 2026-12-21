//! The response a tripped integrity check runs, shared by the
//! [`anti_tamper`](super::anti_tamper) and [`integrity`](super::integrity)
//! protections.

use hao::dotnet::entries::well_known::EnvironmentMethod;
use hao::dotnet::il::Emitter;
use hao::prelude::*;

use crate::Result;

/// What a tripped integrity check does once it detects tampering.
///
/// The default is [`Exit(0)`](Self::Exit), which looks like a clean shutdown.
#[derive(Debug, Clone)]
#[non_exhaustive]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum TamperAction {
    /// Call `Environment.Exit(code)` — an ordinary process exit with the given
    /// code; catchable by nothing, but indistinguishable from a normal exit.
    Exit(i32),
    /// Call `Environment.FailFast(message)` — an immediate, uncatchable crash
    /// (no `finally`, no unhandled-exception handler) with an optional message.
    /// Harder to bypass than a plain exit, at the cost of being conspicuous.
    FailFast(Option<String>),
}

impl Default for TamperAction {
    fn default() -> Self {
        Self::Exit(0)
    }
}

/// A self-contained closure that emits a tamper response onto an [`Emitter`],
/// droppable into a `raw` block or a `catch` handler of a `managed_body!`.
pub(crate) type ActionEmitter = Box<dyn Fn(&mut Emitter)>;

/// Imports the method `action` needs and returns a closure that emits the whole
/// response (push its argument, then the static call) onto an [`Emitter`].
pub(crate) fn action_emitter(module: &mut Module, action: &TamperAction) -> Result<ActionEmitter> {
    Ok(match action {
        TamperAction::Exit(code) => {
            let exit = module.import_well_known_method(EnvironmentMethod::Exit)?;
            let code = *code;
            Box::new(move |e: &mut Emitter| {
                e.ldc_i4(code).call(exit.clone());
            })
        }
        TamperAction::FailFast(message) => {
            let fail_fast = module.import_well_known_method(EnvironmentMethod::FailFast)?;
            let message = message.clone();
            Box::new(move |e: &mut Emitter| {
                match &message {
                    Some(text) => e.ldstr(text.clone()),
                    None => e.ldnull(),
                };
                e.call(fail_fast.clone());
            })
        }
    })
}
