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
//! - [`frame`] — the header giving the size of a method's locals and stack.
//! - [`interp_emit`] — the emitted `HaoVm` interpreter class and its blob.
//! - [`stub`] — the dispatcher that replaces each virtualized method.
//!
//! The modeled subset is the 32-bit integer core (consts, args/locals,
//! arithmetic/bitwise, comparisons, branches) plus method **calls** — `call`,
//! `callvirt` and `newobj` invoked by reflection — `ldstr`, and field access:
//! instance (`ldfld`/`stfld`) and static (`ldsfld`/`stsfld`). The outer method
//! signature may use the int-family, `long`, and reference types (`string`/
//! `object`/a class) for its params and non-void return, and may be an instance
//! method whose `this` is a reference; anything the body or signature uses beyond
//! the modeled subset leaves the method unvirtualized.

pub mod compiler;
pub mod frame;
pub mod interp_emit;
pub mod isa;
pub mod stub;

use hao::dotnet::entries::{Entry, Method};
use hao::dotnet::signature::{MethodSig, PrimitiveType, TypeSig};

use self::frame::FrameHeader;
use self::isa::{OperandCipher, TagPermutation, OPCODE_COUNT};
use crate::pipeline::{Context, Protection};
use crate::Result;

/// VM virtualization (see [module docs](self)). Opt-in: register with
/// [`add_protection_for`](crate::Obfuscator::add_protection_for) and a narrow
/// [`Scope`](crate::Scope).
///
/// Virtualizes methods with no exception handlers whose body uses only the
/// opcodes [`compiler::supported`] admits — the integer core plus
/// reflection-invoked calls (`call`/`callvirt`/`newobj`), `ldstr`, and field
/// access (`ldfld`/`stfld`/`ldsfld`/`stsfld`) — and whose signature is
/// `signature_supported` (int-family / `long` / reference params and non-void
/// return; instance methods with a reference `this`). Anything else is left
/// untouched.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Vm {
    report_skipped: bool,
}

impl Vm {
    /// A VM protection with default settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// When enabled, report how many target methods were left un-virtualized
    /// because they were ineligible (generics, unsupported signatures or types,
    /// exception handlers), so partial coverage is visible. Default off.
    pub fn report_skipped(mut self, enabled: bool) -> Self {
        self.report_skipped = enabled;
        self
    }
}

/// How a value of a given type crosses the VM's boxed-`object[]` ABI boundary
/// (the `Run(int, object[]) -> object` stub ↔ interpreter).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AbiClass {
    /// Int-family (`bool`/`char`/`i1`/`u1`/`i2`/`u2`/`i4`/`u4`): these are all
    /// `int32` on the CIL stack, so the stub boxes them as **`Int32`** (the
    /// interpreter's handlers `unbox.any int32`, which would throw on a value
    /// boxed as its narrower declared type).
    Int,
    /// 64-bit integer (`i8`/`u8`): boxed as `Int64`.
    Long,
    /// A reference type (`string`/`object`/a class): the reference is stored
    /// straight into the `object[]` (no box); a non-`object` return needs a
    /// `castclass` to stay verifiable.
    Ref,
    /// `float` (`System.Single`): boxed as `Single`.
    Single,
    /// `double` (`System.Double`): boxed as `Double`.
    Double,
}

/// The [`AbiClass`] of `ty`, or `None` if the VM cannot marshal it across the
/// stub boundary (native int, structs, generics, arrays, pointers, by-ref, and
/// `void`).
pub(super) fn abi_class(ty: &TypeSig) -> Option<AbiClass> {
    use PrimitiveType as P;
    Some(match ty {
        TypeSig::Primitive(p) => match p {
            P::Boolean | P::Char | P::I1 | P::U1 | P::I2 | P::U2 | P::I4 | P::U4 => AbiClass::Int,
            P::I8 | P::U8 => AbiClass::Long,
            P::R4 => AbiClass::Single,
            P::R8 => AbiClass::Double,
            P::String | P::Object => AbiClass::Ref,
            _ => return None,
        },
        TypeSig::Class(_) => AbiClass::Ref,
        _ => return None,
    })
}

/// Whether the VM can virtualize a method with this signature. Params and the
/// (non-void) return must each be an [`abi_class`]-marshalable type; an instance
/// method is allowed only when its `this` is a reference (`declaring_is_value`
/// is false) — a struct `this` is a managed pointer the VM does not model.
fn signature_supported(sig: &MethodSig, declaring_is_value: bool) -> bool {
    if sig.has_this() && declaring_is_value {
        return false;
    }
    abi_class(&sig.ret).is_some() && sig.params.iter().all(|p| abi_class(p).is_some())
}

/// Whether `method` lives in a generic context — it is itself a generic method,
/// or any enclosing type is generic.
///
/// Such a method can reference generic variables (`!0`/`!!0`) through its own
/// body (e.g. a `ldfld`/`call` on a member of the open generic type), and the
/// interpreter's `.cctor` resolves every recorded member token with
/// `GetMethodFromHandle`/`GetFieldFromHandle` over an `ldtoken` of the member
/// and its declaring type. An open generic declaring type cannot be
/// `ldtoken`'d/resolved this way, which would fault the shared interpreter and
/// so break *every* virtualized method, not just this one. These are left
/// unvirtualized. (A generic method's own signature already fails
/// `signature_supported` because a method-variable parameter has no
/// [`abi_class`]; the enclosing-type check is the case that monomorphic
/// signatures miss.)
fn in_generic_context(method: &Method) -> bool {
    if !method.generic_params.is_empty() {
        return true;
    }
    let mut enclosing = method.declaring_type.upgrade();
    while let Some(ty) = enclosing {
        let ty = ty.get();
        if !ty.generic_params.is_empty() {
            return true;
        }
        enclosing = ty.declaring_type.upgrade();
    }
    false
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
            let declaring_is_value = md
                .declaring_type
                .upgrade()
                .map(|t| t.get().is_value_type())
                .unwrap_or(false);
            if !signature_supported(&md.signature, declaring_is_value)
                || in_generic_context(&md)
                || !body.exception_handlers.is_empty()
            {
                continue;
            }
            let Some(frame) = FrameHeader::of(body) else {
                continue;
            };
            let entry = blob.len() as u32;
            let base = entry + FrameHeader::LEN as u32;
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
            entries.push(entry);
            blob.extend_from_slice(&frame.encode(&cipher));
            blob.extend_from_slice(&bytecode);
            chosen.push((m.clone(), id));
        }
        if self.report_skipped {
            cx.report_count(
                methods.len() - chosen.len(),
                "methods skipped (ineligible for virtualization)",
            );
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

#[cfg(test)]
mod tests {
    use super::Vm;
    use crate::pipeline::{Context, ProgressEvent, Protection};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    /// A module with one method that is ineligible for virtualization (it has an
    /// exception handler), so the VM skips it.
    fn module_with_ineligible_method() -> Module {
        let mut module = Module::new("VmSkip", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let holder = module.add_static_class("VmSkip", "Holder").unwrap();
        holder.add_method(
            Method::public_static("Guarded", MethodSig::new_static(TypeSig::VOID, vec![]))
                .with_body(Emitter::build(|e| {
                    e.try_catch(
                        object,
                        |e| {
                            e.op(OpCode::Nop);
                        },
                        |e| {
                            e.pop();
                        },
                    );
                    e.ret();
                })),
        );
        module
    }

    /// Collect the `detail` strings of every `Report` event a run emits.
    fn reports_of(report_skipped: bool) -> Vec<(String, usize)> {
        let mut module = module_with_ineligible_method();
        let mut events: Vec<(String, usize)> = Vec::new();
        {
            let mut recorder = |e: &ProgressEvent| {
                if let ProgressEvent::Report { count, detail } = e {
                    events.push((detail.clone(), *count));
                }
            };
            let mut cx = Context::new(&mut module, 1, &mut recorder);
            Vm::new()
                .report_skipped(report_skipped)
                .run(&mut cx)
                .unwrap();
        }
        events
    }

    #[test]
    fn report_skipped_reports_ineligible_methods() {
        let events = reports_of(true);
        let skipped = events
            .iter()
            .find(|(detail, _)| detail.contains("skipped"))
            .expect("a skipped-methods report");
        assert!(skipped.1 >= 1, "at least one method was skipped");
    }

    #[test]
    fn report_skipped_is_silent_by_default() {
        let events = reports_of(false);
        assert!(
            !events.iter().any(|(detail, _)| detail.contains("skipped")),
            "no skipped report without report_skipped(true)"
        );
    }
}
