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
//! - [`isa`] — the normalized VM instruction set and its (de)serializer.
//! - [`compiler`] — a method's CIL → VM bytecode, with the `supported` gate.
//! - [`interp_emit`] — the emitted `HaoVm` interpreter class and its blob.
//! - [`stub`] — the dispatcher that replaces each virtualized method.
//!
//! The modeled subset is the 32-bit integer core (consts, args/locals,
//! arithmetic/bitwise, comparisons, branches) plus method **calls** — `call`,
//! `callvirt` and `newobj` invoked by reflection — `ldstr`, and field access:
//! instance (`ldfld`/`stfld`) and static (`ldsfld`/`stsfld`). The outer method
//! signature
//! must still be `int(int…)` (the stub's ABI); anything the body uses beyond the
//! subset leaves the method unvirtualized.

pub mod compiler;
pub mod interp_emit;
pub mod isa;
pub mod stub;

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::signature::{MethodSig, PrimitiveType, TypeSig};

use self::isa::{OperandCipher, TagPermutation, OPCODE_COUNT};
use crate::pipeline::{Context, Protection};
use crate::Result;

/// VM virtualization (see [module docs](self)). Opt-in: register with
/// [`add_protection_for`](crate::Obfuscator::add_protection_for) and a narrow
/// [`Scope`](crate::Scope).
///
/// Virtualizes static `int(int…)` methods with no exception handlers whose body
/// uses only the opcodes [`compiler::supported`] admits — the integer core plus
/// reflection-invoked calls (`call`/`callvirt`/`newobj`), `ldstr`, and field
/// access (`ldfld`/`stfld`/`ldsfld`/`stsfld`). Anything else is left untouched.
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

        // Per-build hardening, all drawn from this run's RNG: a shuffled
        // opcode-tag alphabet, an encryption key for the bytecode blob, and an
        // operand cipher that XOR-keys every slot index, immediate and branch
        // target so two builds share no operand bytes.
        let mut rng = cx.rng.stream(self.name());
        let mut forward = [0u8; OPCODE_COUNT];
        for (i, slot) in forward.iter_mut().enumerate() {
            *slot = i as u8;
        }
        rng.shuffle(&mut forward);
        let perm = TagPermutation::new(forward);
        let key = rng.next_u32() as i32;
        let cipher = OperandCipher {
            u16_key: rng.next_u32() as u16,
            i32_key: rng.next_u32() as i32,
            i64_key: rng.next_u64() as i64,
        };

        // Compile each eligible method into the shared blob; record its entry.
        // The method/field/string tables are shared too, so a call/ldfld/ldstr
        // index is global; a method that fails partway is rolled back.
        let mut blob: Vec<u8> = Vec::new();
        let mut entries: Vec<u32> = Vec::new();
        let mut tables = compiler::Tables::default();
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
            let saved = (
                tables.methods.len(),
                tables.fields.len(),
                tables.strings.len(),
            );
            let Ok(bytecode) = compiler::compile_with(body, base, &mut tables, &perm, &cipher)
            else {
                tables.methods.truncate(saved.0);
                tables.fields.truncate(saved.1);
                tables.strings.truncate(saved.2);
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

        let vm = interp_emit::emit(cx.module, &blob, &entries, &tables, &perm, key, &cipher)?;
        for (method, id) in &chosen {
            stub::install(cx.module, method, &vm.run, *id)?;
        }
        cx.report_count(chosen.len(), "methods virtualized");
        Ok(())
    }
}
