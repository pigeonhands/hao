//! VM virtualization: rewrite a method's CIL into custom bytecode run by an
//! embedded interpreter, so a decompiler sees only a dispatcher.
//!
//! This is the heaviest protection (large size, 10–100× runtime cost), so it is
//! **opt-in only** — registered via
//! [`add_protection_for`](crate::Obfuscator::add_protection_for) against a
//! narrow [`Scope`](crate::Scope), never part of
//! [`Obfuscator::all`](crate::Obfuscator::all) — and meant for a few hand-picked
//! methods.
//!
//! The pieces:
//! - [`isa`] — the normalized, call-free VM instruction set and its
//!   (de)serializer.
//! - [`compiler`] — a method's CIL → VM bytecode, with the `supported` gate.
//! - interpreter emission and the call stub land in sibling modules as the
//!   phases progress.

pub mod compiler;
pub mod interp_emit;
pub mod isa;
pub mod stub;

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::signature::{MethodSig, PrimitiveType, TypeSig};

use crate::pipeline::{Context, Protection};
use crate::Result;

/// VM virtualization (see [module docs](self)). Opt-in: register with
/// [`add_protection_for`](crate::Obfuscator::add_protection_for) and a narrow
/// [`Scope`](crate::Scope).
///
/// v1 virtualizes the call-free 32-bit integer core: methods with no exception
/// handlers, `int` parameters and an `int` return, whose body uses only the
/// opcodes [`compiler::supported`] admits. Anything else is left untouched.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Vm {}

impl Vm {
    /// A VM protection with default settings.
    pub fn new() -> Self {
        Self {}
    }
}

/// Whether `ty` is `System.Int32`.
fn is_i32(ty: &TypeSig) -> bool {
    matches!(ty, TypeSig::Primitive(PrimitiveType::I4))
}

/// Whether the v1 VM can virtualize a method with this signature: `int(int…)`.
fn signature_supported(sig: &MethodSig) -> bool {
    !sig.has_this() && is_i32(&sig.ret) && sig.params.iter().all(is_i32)
}

impl Protection for Vm {
    fn name(&self) -> &str {
        "vm"
    }

    fn run(&self, cx: &mut Context<'_>) -> Result<()> {
        // Snapshot the targets before injecting HaoVm, so its own methods are
        // never themselves virtualized.
        let methods: Vec<Entry<Method>> = cx.target_methods().collect();

        // Compile each eligible method into the shared blob; record its entry.
        let mut blob: Vec<u8> = Vec::new();
        let mut entries: Vec<u32> = Vec::new();
        let mut chosen: Vec<(Entry<Method>, i32)> = Vec::new();
        for m in &methods {
            let md = m.get();
            let Some(body) = md.body.as_ref() else {
                continue;
            };
            if !signature_supported(&md.signature)
                || !body.exception_handlers.is_empty()
                || body.locals.len() > interp_emit::MAX_LOCALS as usize
            {
                continue;
            }
            let base = blob.len() as u32;
            let Ok(bytecode) = compiler::compile(body, base) else {
                continue;
            };
            drop(md);
            let id = entries.len() as i32;
            entries.push(base);
            blob.extend_from_slice(&bytecode);
            chosen.push((m.clone(), id));
        }
        if chosen.is_empty() {
            return Ok(());
        }

        let vm = interp_emit::emit(cx.module, &blob, &entries)?;
        for (method, id) in &chosen {
            stub::install(cx.module, method, &vm.run, *id)?;
        }
        cx.report_count(chosen.len(), "methods virtualized");
        Ok(())
    }
}
