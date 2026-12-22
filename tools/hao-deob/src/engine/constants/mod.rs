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
//! A decrypter call is replaced only when the interpreter finds it a function
//! of its arguments and of the statics that hold the same value at every call
//! ([`Purity::ArgumentsOnly`](hao_vm::Purity::ArgumentsOnly)), so inlining it
//! preserves behavior. Methods that *write* statics are run only as
//! initializers (for their effect on the buffer), never inlined, so no store
//! is ever dropped.

mod folding;
mod initialization;
mod initializers;
mod mutability;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashSet;

use hao::dotnet::entries::{Entry, Field, Method, TypeDef};
use hao::dotnet::il::MemberToken;
use hao::dotnet::md::streams::tables_stream::FieldFlags;

use self::folding::{fold_readonly_static_scalars, fold_static_array_reads, Store};
use self::initialization::Initialization;
use self::initializers::run_initializers;
use self::mutability::{
    externally_visible_statics, holds_mutable_storage, runtime_mutated_reference_statics,
    runtime_written_statics, spread_to_shared_storage,
};
use crate::engine::interp::{self, Host, RunCache, StaticStore, VmError};
use crate::engine::module_host::{ModuleIntrinsics, ModuleResources};
use crate::engine::purity::{self, Initialized};
use crate::engine::value::Value;
use crate::engine::{blocks::Blocks, inline};
use crate::prelude::*;

/// Decrypts ConfuserEx constants in `module`: populate the static buffer by
/// running the initializers, then inline every resolvable decrypter call.
/// Returns whether anything was inlined.
/// Folds decrypter/constant calls back to literals across the module, returning
/// how many calls were inlined.
// `Entry<Field>` keys below carry interior mutability but hash/compare purely by
// pointer identity (see hao's `Entry` impls), so `mutable_key_type` is a false
// positive here — the key's observable hash never changes.
pub fn decrypt(module: &mut Module) -> usize {
    decrypt_trusting(module, |_| false)
}

/// [`decrypt`], treating the statics of every type `protector_type` accepts
/// as private to the module even when they are public: a protector's own
/// injected scaffolding (a public constant pool) is written only by the
/// protector's code, whatever its visibility. Any other public static of a
/// visible type may be assigned by another assembly and is never folded.
#[allow(clippy::mutable_key_type)]
pub fn decrypt_trusting(module: &mut Module, protector_type: fn(&TypeDef) -> bool) -> usize {
    let resources = ModuleResources::new(module);
    let mut statics = StaticStore::new();
    // Only bodies are rewritten below, so what the runs look up in the
    // module's metadata holds throughout.
    let mut run_cache = RunCache::new();

    // The method set is walked by every pass below; compute it once.
    let methods = module.all_methods();
    // Running the `.cctor`s fills the store; `incomplete` are the statics left by
    // a cctor that *bailed* partway (an unknown `brtrue`/unsupported op stops the
    // run with a partial store), whose values are not sound constants.
    let incomplete = run_initializers(module, &methods, &mut statics, &mut run_cache, &resources);

    // Static fields that are *not* invariant at runtime, so folding a read of
    // them to a cctor-time value would be stale: those reassigned at runtime
    // (`stsfld`, or address-taken via `ldsflda`), and, for arrays, those whose
    // elements are mutated (`stelem`/`ldelema`). Both folders below skip them.
    // A field left by an incomplete cctor is lumped in: it is folded only if its
    // declaring cctor ran to `ret` and no bailing cctor wrote it.
    let initialization = Initialization::of(module, &methods, move |method| {
        method.get().is_externally_visible()
            && !method
                .get()
                .declaring_type
                .upgrade()
                .is_some_and(|owner| protector_type(&owner.get()))
    });
    // Types whose initialization writes more than their own statics: a read
    // of one of their statics is also what makes that write happen.
    let mut observable_initializations = incomplete.types;
    let mut written = runtime_written_statics(
        module,
        &methods,
        &initialization,
        &mut observable_initializations,
    );
    written.extend(incomplete.fields);
    // Another assembly may assign a visible static (unless it is readonly) or
    // write the elements of a visible array.
    let visible = externally_visible_statics(module, protector_type);
    let mut array_mutated = runtime_mutated_reference_statics(
        module,
        &methods,
        &initialization,
        &mut observable_initializations,
    );
    written.extend(
        observable_initializations
            .iter()
            .flat_map(|owner| owner.get().fields.clone()),
    );
    array_mutated.extend(
        visible
            .iter()
            .filter(|field| holds_mutable_storage(field))
            .cloned(),
    );
    spread_to_shared_storage(&mut array_mutated, &statics);
    written.extend(
        visible
            .into_iter()
            .filter(|f| !f.get().flags.contains(FieldFlags::InitOnly)),
    );

    // Fold constant-pool reads (`ldsfld pool; ldc idx; ldelem`) and reads of
    // cctor-only (effectively readonly) static scalars against the now populated
    // static store, before the call inlining — this turns field-keyed opaque
    // guards back into constant ones for the later control-flow simplification.
    let mut store = Store {
        statics: &mut statics,
        run_cache: &mut run_cache,
        resources: &resources,
    };
    let pooled = fold_static_array_reads(
        module,
        &methods,
        &mut store,
        &written,
        &array_mutated,
        &initialization,
    );
    let scalars = fold_readonly_static_scalars(&methods, &mut store, &written, &initialization);

    // What a decrypter reads must be the same at every call: neither a static
    // that is reassigned nor an array or object that is written through one.
    let mut unstable = written;
    unstable.extend(array_mutated);
    let resolver = DecrypterResolver {
        statics: RefCell::new(statics),
        run_cache: RefCell::new(run_cache),
        resources,
        unstable,
        observable_initializations,
        initialization,
        rewriting: RefCell::new(None),
    };
    let mut decrypted = 0;
    for method in &methods {
        resolver.rewriting.replace(Some(method.clone()));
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

/// Resolves a decrypter call by running the decrypter as a function of its
/// arguments alone over the populated static store, with the module's
/// resources available to it.
struct DecrypterResolver<'a> {
    statics: RefCell<StaticStore>,
    run_cache: RefCell<RunCache>,
    resources: ModuleResources<'a>,
    /// Statics whose value at a call isn't the initialized one (written at
    /// runtime, by another assembly, or left by an incomplete `.cctor`), and
    /// those holding an array or object that may be written. A run reads no
    /// other static of the module's.
    unstable: HashSet<Entry<Field>>,
    /// The types whose `.cctor` does more than assign their own statics, or
    /// didn't run to completion.
    observable_initializations: HashSet<Entry<TypeDef>>,
    initialization: Initialization,
    /// The method whose calls are being resolved.
    rewriting: RefCell<Option<Entry<Method>>>,
}

impl DecrypterResolver<'_> {
    /// The value a call of `callee` with `args` returns when it is a function
    /// of them and of the statics that never change, or why it isn't known.
    fn evaluate(
        &self,
        callee: &MemberToken,
        args: &[Value],
    ) -> std::result::Result<Value, VmError> {
        // Resolves a generic decrypter (`Decrypt<T>`, a MethodSpec) to its
        // definition too.
        let method = interp::callee_method(callee).ok_or(VmError::NotInterpretable)?;
        if !purity::are_plain_data(args) {
            return Err(VmError::NotInterpretable);
        }
        let owner = method.get().declaring_type.upgrade();
        let evaluated = {
            let method = method.get();
            let body = method.body.as_ref().ok_or(VmError::NotInterpretable)?;
            let initialized = Initialized {
                statics: &mut self.statics.borrow_mut(),
                // A static of a generic instantiation isn't one the module's
                // bodies were searched for writes of.
                is_invariant: &|field| {
                    field.type_args.is_empty() && !self.unstable.contains(&field.field)
                },
                host: Host {
                    intrinsics: &ModuleIntrinsics::new(&self.resources),
                    ..Host::default()
                },
            };
            purity::evaluate(
                body,
                args,
                Some(initialized),
                Some(&mut self.run_cache.borrow_mut()),
            )?
        };
        // The initializers of the types the run used ran before it, against
        // the store: replacing the call must drop nothing one of them does.
        let drops_an_initializer = owner.iter().chain(&evaluated.types_used).any(|ty| {
            !self.initialization.is_module_type(ty) && self.observable_initializations.contains(ty)
        });
        // And where the call stands they must have finished: a call made
        // while what it reads is still being initialized doesn't see the
        // values the store holds.
        let rewriting = self.rewriting.borrow();
        let reads_early = rewriting.as_ref().is_some_and(|rewriting| {
            evaluated.owners_of_statics_read().any(|owner| {
                self.initialization
                    .may_run_while_initializing(rewriting, &owner)
            })
        });
        if drops_an_initializer || reads_early {
            return Err(VmError::NotInterpretable);
        }
        Ok(evaluated.value)
    }
}

impl inline::CallResolver for DecrypterResolver<'_> {
    fn resolve(&self, callee: &MemberToken, args: &[Value]) -> Option<Value> {
        self.evaluate(callee, args).ok()
    }

    fn may_resolve(&self, callee: &MemberToken) -> bool {
        let Some(callee) = interp::callee_method(callee) else {
            return false;
        };
        // The method being rewritten has no body while it is.
        let callee = callee.get();
        callee
            .body
            .as_ref()
            .is_some_and(interp::is_interpretable_with_statics)
    }
}
