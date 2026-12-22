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
mod initialization;
mod initializers;
mod mutability;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use hao::dotnet::entries::{Entry, Field, Method, TypeDef};
use hao::dotnet::il::MemberToken;
use hao::dotnet::md::streams::tables_stream::FieldFlags;

use self::folding::{fold_readonly_static_scalars, fold_static_array_reads};
use self::initialization::Initialization;
use self::initializers::run_initializers;
use self::mutability::{
    externally_visible_statics, holds_mutable_storage, runtime_mutated_reference_statics,
    runtime_written_statics, spread_to_shared_storage,
};
use crate::engine::access::method_externally_visible;
use crate::engine::interp::{self, Host, StaticStore, VmOptions};
use crate::engine::module_host::{ModuleIntrinsics, ModuleResources};
use crate::engine::purity::{self, DelegateTargets, StaticReads, StaticsChanged};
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
    let initialization = Initialization::of(module, &methods, move |method| {
        method_externally_visible(method)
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
    let pooled = fold_static_array_reads(
        module,
        &methods,
        &mut statics,
        &resources,
        &written,
        &array_mutated,
        &initialization,
    );
    let scalars = fold_readonly_static_scalars(
        &methods,
        &mut statics,
        &resources,
        &written,
        &initialization,
    );

    // What a decrypter reads must be the same at every call: neither a static
    // that is reassigned nor an array or object that is written through one.
    let mut unstable = written;
    unstable.extend(array_mutated);
    let resolver = DecrypterResolver {
        statics: RefCell::new(statics),
        delegate_targets: DelegateTargets::of(&methods),
        resources,
        unstable,
        observable_initializations,
        initialization,
        rewriting: RefCell::new(None),
        statics_read: RefCell::default(),
        statics_changed: Cell::new(false),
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

/// Resolves a decrypter call by running the (read-only) decrypter over the
/// populated static store, with the module's resources available to it.
struct DecrypterResolver<'a> {
    statics: RefCell<StaticStore>,
    resources: ModuleResources<'a>,
    /// Statics whose value at a call isn't the initialized one (written at
    /// runtime, by another assembly, or left by an incomplete `.cctor`), and
    /// those holding an array or object that may be written.
    unstable: HashSet<Entry<Field>>,
    /// What a delegate one of the statics holds may enter.
    delegate_targets: DelegateTargets,
    /// The types whose `.cctor` does more than assign their own statics, or
    /// didn't run to completion.
    observable_initializations: HashSet<Entry<TypeDef>>,
    initialization: Initialization,
    /// The method whose calls are being resolved.
    rewriting: RefCell<Option<Entry<Method>>>,
    /// [`statics_read`](Self::statics_read) for each callee met so far.
    /// Replacing calls in a body never changes the answer for it.
    statics_read: RefCell<HashMap<Entry<Method>, Option<Rc<StaticsRead>>>>,
    /// Set once a run changed the statics although nothing it could enter
    /// names a write: the store no longer holds the initialized values, so
    /// nothing more is resolved against it.
    statics_changed: Cell<bool>,
}

/// The types whose statics a call may read.
type StaticsRead = HashSet<Entry<TypeDef>>;

impl DecrypterResolver<'_> {
    /// The types whose statics a call of `method` may read, when the call may
    /// be replaced by the value it returns: nothing it may enter writes a
    /// static or reads an unstable one. `None` when it may not.
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
    fn statics_read(&self, method: &Entry<Method>) -> Option<Rc<StaticsRead>> {
        if let Some(known) = self.statics_read.borrow().get(method) {
            return known.clone();
        }
        let read = RefCell::new(StaticsRead::new());
        let is_function = purity::is_function_of_arguments(
            method,
            &StaticReads::Initialized {
                is_stable: &|field| {
                    read.borrow_mut()
                        .extend(field.get().declaring_type.upgrade());
                    !self.unstable.contains(field)
                },
                initializes_silently: &|owner| {
                    self.initialization.is_module_type(owner)
                        || !self.observable_initializations.contains(owner)
                },
                delegate_targets: &self.delegate_targets,
            },
        );
        let read = is_function.then(|| Rc::new(read.into_inner()));
        self.statics_read
            .borrow_mut()
            .insert(method.clone(), read.clone());
        read
    }
}

impl inline::CallResolver for DecrypterResolver<'_> {
    fn resolve(&self, callee: &MemberToken, args: &[Value]) -> Option<Value> {
        // Resolves a generic decrypter (`Decrypt<T>`, a MethodSpec) to its
        // definition too.
        if self.statics_changed.get() || !purity::are_scalar_arguments(args) {
            return None;
        }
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
        let evaluated =
            purity::evaluate_leaving_statics(&mut self.statics.borrow_mut(), |statics| {
                interp::Run::body(body)
                    .args(args)
                    .statics(statics)
                    .options(opts)
                    .value()
            });
        match evaluated {
            Ok(value) => value,
            Err(StaticsChanged) => {
                self.statics_changed.set(true);
                None
            }
        }
    }

    fn may_resolve(&self, callee: &MemberToken) -> bool {
        let Some(callee) = interp::callee_method(callee) else {
            return false;
        };
        // The method being rewritten has no body while it is.
        if callee.get().body.is_none() {
            return false;
        }
        let Some(statics_read) = self.statics_read(&callee) else {
            return false;
        };
        // A call made while what it reads is still being initialized doesn't
        // see the values the store holds.
        let rewriting = self.rewriting.borrow();
        let settled = rewriting.as_ref().is_none_or(|rewriting| {
            !statics_read.iter().any(|owner| {
                self.initialization
                    .may_run_while_initializing(rewriting, owner)
            })
        });
        settled
            && callee
                .get()
                .body
                .as_ref()
                .is_some_and(interp::is_interpretable_with_statics)
    }
}
