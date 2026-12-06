//! The anti-debug protection (managed, pure IL).
//!
//! Injects a check into the module's static constructor (`<Module>::.cctor`,
//! created if absent) that calls [`Environment.Exit`] when a managed debugger is
//! attached (`System.Diagnostics.Debugger.IsAttached`). The module initializer
//! runs before any of the module's code, so the check happens at startup.
//!
//! This uses only BCL calls — no P/Invoke and no native code — so it stays
//! portable. Stronger, harder-to-bypass checks are a follow-up.

use crate::pipeline::{Context, Protection};
use crate::Result;
use hao::prelude::*;

/// The anti-debug protection.
#[derive(Debug, Clone, Default)]
pub struct AntiDebug {
    _private: (),
}

impl AntiDebug {
    /// An anti-debug protection with default settings.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Protection for AntiDebug {
    fn name(&self) -> &str {
        "anti-debug"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        let is_attached = cx.module.import_corlib_method(
            ("System.Diagnostics", "Debugger"),
            "get_IsAttached",
            MethodSig::new_static(TypeSig::BOOL, vec![]),
        )?;
        let exit = cx.module.import_corlib_method(
            ("System", "Environment"),
            "Exit",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )?;

        let Some(global) = cx.module.global_type() else {
            return Ok(());
        };

        // Prefer an existing module cctor; otherwise create one.
        let cctor = global
            .get()
            .methods
            .iter()
            .find(|m| m.get().is_cctor())
            .cloned();
        match cctor {
            Some(cctor) => prepend_check(&cctor, is_attached, exit),
            None => {
                let body = Emitter::build(|e| {
                    let skip = e.label();
                    e.emit(Instruction::call(is_attached));
                    e.branch(OpCode::Brfalse, skip);
                    e.ldc_i4(0).emit(Instruction::call(exit));
                    e.mark(skip);
                    e.ret();
                });
                global.add_method(
                    Method::new(
                        MethodFlags::Static
                            | MethodFlags::HideBySig
                            | MethodFlags::SpecialName
                            | MethodFlags::RTSpecialName,
                        ".cctor",
                        MethodSig::new_static(TypeSig::VOID, vec![]),
                    )
                    .with_body(body),
                );
            }
        }
        Ok(())
    }
}

/// Prepends `if (Debugger.IsAttached) Environment.Exit(0);` to an existing cctor.
fn prepend_check(cctor: &Entry<Method>, is_attached: MemberToken, exit: MemberToken) {
    let mut md = cctor.get_mut();
    let Some(body) = md.body.as_mut() else {
        return;
    };
    // The 4 prefix instructions; the brfalse skips to the first original
    // instruction, which moves to index 4 after the insert.
    let prefix = [
        Instruction::call(is_attached),
        Instruction::new(OpCode::Brfalse, Operand::Target(Label(4))),
        Instruction::ldc_i4(0),
        Instruction::call(exit),
    ];
    body.insert(0, prefix);
}
