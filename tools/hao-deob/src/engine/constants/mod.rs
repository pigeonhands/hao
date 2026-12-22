//! ConfuserEx constant/string decryption.
//!
//! ConfuserEx replaces every literal with a call to a decrypter — `ldc.i4 <id>;
//! call Decrypt(<id>)` — backed by a static buffer that a module initializer
//! fills (from FieldRVA, via `RuntimeHelpers.InitializeArray`, transformed by a
//! keystream). We undo it by *executing* that runtime with the
//! [interpreter](crate::engine::interp): run the initializers to populate the
//! static buffer, then replace each resolvable decrypter call with the literal
//! it computes.
//!
//! Decryption runs the decrypter — a read-only function of its arguments and the
//! shared statics — so inlining it preserves behavior. Methods that *write*
//! statics are run only as initializers (for their effect on the buffer), never
//! inlined, so no store is ever dropped.

mod folding;
mod initializers;
mod mutability;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use hao::dotnet::entries::{Entry, Field, Method, TypeDef};
use hao::dotnet::il::{MemberToken, MethodBody, OpCode};
use hao::dotnet::md::streams::tables_stream::FieldFlags;

use self::folding::{fold_readonly_static_scalars, fold_static_array_reads};
use self::initializers::run_initializers;
use self::mutability::{
    externally_visible_statics, runtime_mutated_array_statics, runtime_written_statics,
    static_field,
};
use crate::engine::interp::{self, Host, StaticStore, VmOptions};
use crate::engine::module_host::{ModuleIntrinsics, ModuleResources};
use crate::engine::{blocks::Blocks, inline};
use crate::prelude::*;
use hao_vm::Purity;

/// Decrypts ConfuserEx constants in `module`: populate the static buffer by
/// running the initializers, then inline every resolvable decrypter call.
/// Returns whether anything was inlined.
/// Folds decrypter/constant calls back to literals across the module, returning
/// how many calls were inlined.
// `Entry<Field>` keys below carry interior mutability but hash/compare purely by
// pointer identity (see hao's `Entry` impls), so `mutable_key_type` is a false
// positive here — the key's observable hash never changes.
pub fn decrypt(module: &Module) -> usize {
    decrypt_trusting(module, |_| false)
}

/// [`decrypt`], treating the statics of every type `protector_type` accepts
/// as private to the module even when they are public: a protector's own
/// injected scaffolding (a public constant pool) is written only by the
/// protector's code, whatever its visibility. Any other public static of a
/// visible type may be assigned by another assembly and is never folded.
#[allow(clippy::mutable_key_type)]
pub fn decrypt_trusting(module: &Module, protector_type: fn(&TypeDef) -> bool) -> usize {
    let resources = ModuleResources::new(module);
    let mut statics = StaticStore::new();

    // The method set is walked by every pass below; compute it once.
    let methods = module.all_methods();
    // Running the `.cctor`s fills the store; `incomplete` are the statics left by
    // a cctor that *bailed* partway (an unknown `brtrue`/unsupported op stops the
    // run with a partial store), whose values are not sound constants.
    let incomplete = run_initializers(module, &methods, &mut statics, &resources);

    // Static fields that are *not* invariant at runtime, so folding a read of
    // them to a cctor-time value would be stale: those reassigned at runtime
    // (`stsfld`, or address-taken via `ldsflda`), and, for arrays, those whose
    // elements are mutated (`stelem`/`ldelema`). Both folders below skip them.
    // A field left by an incomplete cctor is lumped in: it is folded only if its
    // declaring cctor ran to `ret` and no bailing cctor wrote it.
    let mut written = runtime_written_statics(module, &methods);
    written.extend(incomplete);
    // Another assembly may assign a visible static (unless it is readonly) or
    // write the elements of a visible array.
    let visible = externally_visible_statics(module, protector_type);
    let mut array_mutated = runtime_mutated_array_statics(module, &methods);
    array_mutated.extend(visible.iter().cloned());
    written.extend(
        visible
            .into_iter()
            .filter(|f| !f.get().flags.contains(FieldFlags::InitOnly)),
    );

    // Fold constant-pool reads (`ldsfld pool; ldc idx; ldelem`) and reads of
    // cctor-only (effectively readonly) static scalars against the now populated
    // static store, before the call inlining — this turns field-keyed opaque
    // guards back into constant ones for the later control-flow simplification.
    let pooled = fold_static_array_reads(
        module,
        &methods,
        &mut statics,
        &resources,
        &written,
        &array_mutated,
    );
    let scalars = fold_readonly_static_scalars(&methods, &mut statics, &resources, &written);

    let resolver = DecrypterResolver {
        statics: RefCell::new(statics),
        module,
        resources,
        unstable: written,
        read_only: RefCell::default(),
    };
    let mut decrypted = 0;
    for method in &methods {
        method.edit_body(|body| {
            if !body
                .instructions
                .iter()
                .any(|insn| inline::is_candidate(insn, &resolver))
            {
                return;
            }
            let Ok(mut blocks) = Blocks::from_body(body) else {
                return;
            };
            let inlined = inline::inline_calls_counting(&mut blocks, &resolver);
            if inlined > 0 {
                *body = blocks.to_body();
                decrypted += inlined;
            }
        });
    }
    decrypted + pooled + scalars
}

/// Resolves a decrypter call by running the (read-only) decrypter over the
/// populated static store, with the module's resources available to it.
struct DecrypterResolver<'a> {
    statics: RefCell<StaticStore>,
    module: &'a Module,
    resources: ModuleResources<'a>,
    /// Statics whose value at a call isn't the initialized one (written at
    /// runtime, by another assembly, or left by an incomplete `.cctor`).
    unstable: HashSet<Entry<Field>>,
    /// [`is_read_only`](Self::is_read_only) for each callee met so far. Replacing
    /// calls in a body never changes the answer for it.
    read_only: RefCell<HashMap<Entry<Method>, bool>>,
}

impl DecrypterResolver<'_> {
    /// Whether `method`'s `body` neither writes a static nor reads an unstable
    /// one, so that a call of it may be replaced by the value it returns.
    fn is_read_only(&self, method: &Method, body: &MethodBody) -> bool {
        // A callee that writes a static could not be replaced by its return
        // value without dropping that write.
        method.is_static()
            && !writes_static(body)
            // Nor one whose result depends on a static that changes at runtime.
            && !body.instructions.iter().any(|i| {
                i.opcode == OpCode::Ldsfld
                    && static_field(self.module, i).is_some_and(|f| self.unstable.contains(&f))
            })
    }
}

impl inline::CallResolver for DecrypterResolver<'_> {
    fn resolve(&self, callee: &MemberToken, args: &[Value]) -> Option<Value> {
        // Resolves a generic decrypter (`Decrypt<T>`, a MethodSpec) to its
        // definition too.
        let method = interp::callee_method(callee)?;
        let method = method.get();
        let body = method.body.as_ref()?;
        // Strict: a decrypter that prints, reads the environment or reaches an
        // unmodeled call can't be replaced by the value one run computed.
        let opts = VmOptions {
            host: Host {
                intrinsics: &ModuleIntrinsics::new(&self.resources),
                ..Host::default()
            },
            purity: Purity::Strict,
            init_types: true,
            ..VmOptions::default()
        };
        interp::Run::body(body)
            .args(args)
            .statics(&mut self.statics.borrow_mut())
            .options(opts)
            .value()
    }

    fn may_resolve(&self, callee: &MemberToken) -> bool {
        let Some(callee) = interp::callee_method(callee) else {
            return false;
        };
        let method = callee.get();
        // The method being rewritten has no body while it is.
        let Some(body) = method.body.as_ref() else {
            return false;
        };
        let read_only = *self
            .read_only
            .borrow_mut()
            .entry(callee.clone())
            .or_insert_with(|| self.is_read_only(&method, body));
        read_only && interp::is_interpretable_with_statics(body)
    }
}

/// Whether a method body writes any static field.
fn writes_static(body: &MethodBody) -> bool {
    body.instructions.iter().any(|i| i.opcode == OpCode::Stsfld)
}
