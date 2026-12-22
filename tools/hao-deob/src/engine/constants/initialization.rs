//! When a static holds its final value: which methods may run while a type is
//! still being initialized, and which writes are part of that initialization.
//!
//! A static's `.cctor`-time value can stand in for a read only if the read runs
//! after the initialization that produced it. The initialization of a type's
//! statics is its own `.cctor` and the module initializer (which runs before
//! everything else); a method either of them may enter can run while the
//! statics are half-assigned. A write from any other `.cctor` happens whenever
//! that other type is first used, so it counts as a write at run time.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use hao::dotnet::entries::{Entry, Field, Method, TypeDef};
use hao::dotnet::il::{OpCode, Operand};
use hao::dotnet::md::streams::tables_stream::MethodFlags;
use hao::Module;

use crate::engine::interp;

/// One instruction naming a method.
struct Use {
    /// The method whose body holds the instruction.
    user: Entry<Method>,
    /// Whether it is a plain `call`, rather than a virtual call or an address
    /// taken for a delegate.
    is_call: bool,
}

type MethodPredicate = dyn Fn(&Entry<Method>) -> bool;
type MethodAndType = (Entry<Method>, Entry<TypeDef>);

/// Which methods run during which type's initialization.
pub(super) struct Initialization {
    /// The module's global type, whose `.cctor` is the module initializer.
    module_type: Option<Entry<TypeDef>>,
    entry_point: Option<Entry<Method>>,
    /// For each method an initializer may enter, the types whose
    /// initialization may be in progress when it runs.
    in_progress: HashMap<Entry<Method>, HashSet<Entry<TypeDef>>>,
    /// Every instruction naming each method.
    uses: HashMap<Entry<Method>, Vec<Use>>,
    /// Whether another assembly can call a method; decided by the caller, who
    /// knows which types are a protector's own.
    externally_callable: Box<MethodPredicate>,
    /// [`runs_only_while_initializing`](Self::runs_only_while_initializing),
    /// by method and type.
    initializer_only: RefCell<HashMap<MethodAndType, bool>>,
}

impl Initialization {
    /// Analyses `methods`, all the methods of `module`.
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
    pub(super) fn of(
        module: &Module,
        methods: &[Entry<Method>],
        externally_callable: impl Fn(&Entry<Method>) -> bool + 'static,
    ) -> Self {
        let mut uses: HashMap<Entry<Method>, Vec<Use>> = HashMap::new();
        let mut dispatch_targets: HashSet<Entry<Method>> = HashSet::new();
        for user in methods {
            let method = user.get();
            if method.flags.contains(MethodFlags::Virtual) {
                dispatch_targets.insert(user.clone());
            }
            let Some(body) = method.body.as_ref() else {
                continue;
            };
            for instruction in &body.instructions {
                let Operand::Token(token) = &instruction.operand else {
                    continue;
                };
                let Some(callee) = interp::callee_method(token) else {
                    continue;
                };
                if matches!(instruction.opcode, OpCode::Ldftn | OpCode::Ldvirtftn) {
                    dispatch_targets.insert(callee.clone());
                }
                uses.entry(callee).or_default().push(Use {
                    user: user.clone(),
                    is_call: instruction.opcode == OpCode::Call,
                });
            }
        }

        let mut in_progress: HashMap<Entry<Method>, HashSet<Entry<TypeDef>>> = HashMap::new();
        for initializer in methods.iter().filter(|method| method.get().is_cctor()) {
            let Some(owner) = initializer.get().declaring_type.upgrade() else {
                continue;
            };
            for entered in entered_by(initializer, &dispatch_targets) {
                in_progress
                    .entry(entered)
                    .or_default()
                    .insert(owner.clone());
            }
        }
        Self {
            module_type: module.types.first().cloned(),
            entry_point: module.entry_point.clone(),
            in_progress,
            uses,
            externally_callable: Box::new(externally_callable),
            initializer_only: RefCell::default(),
        }
    }

    /// Whether `owner` is the module's global type, whose `.cctor` runs when
    /// the module loads.
    pub(super) fn is_module_type(&self, owner: &Entry<TypeDef>) -> bool {
        Some(owner) == self.module_type.as_ref()
    }

    /// Whether `method` is the initializer of `field`'s statics: the `.cctor`
    /// of its declaring type, or the module initializer.
    pub(super) fn is_initializer_of(&self, method: &Entry<Method>, field: &Entry<Field>) -> bool {
        field
            .get()
            .declaring_type
            .upgrade()
            .is_some_and(|owner| self.is_initializer_of_type(method, &owner))
    }

    fn is_initializer_of_type(&self, method: &Entry<Method>, owner: &Entry<TypeDef>) -> bool {
        let method = method.get();
        method.is_cctor()
            && method.declaring_type.upgrade().is_some_and(|declaring| {
                declaring == *owner || Some(&declaring) == self.module_type.as_ref()
            })
    }

    /// Whether a write of `field` in `writer` is part of the field's
    /// initialization: `writer` is its initializer, or a method that can only
    /// run when called from it.
    pub(super) fn writes_while_initializing(
        &self,
        writer: &Entry<Method>,
        field: &Entry<Field>,
    ) -> bool {
        field
            .get()
            .declaring_type
            .upgrade()
            .is_some_and(|owner| self.runs_only_while_initializing(writer, &owner))
    }

    /// Whether `method` is the initializer of `owner`'s statics, or is only
    /// ever called (directly, by a plain `call`) from methods that are.
    fn runs_only_while_initializing(&self, method: &Entry<Method>, owner: &Entry<TypeDef>) -> bool {
        if self.is_initializer_of_type(method, owner) {
            return true;
        }
        let key = (method.clone(), owner.clone());
        if let Some(known) = self.initializer_only.borrow().get(&key) {
            return *known;
        }
        // A method that (indirectly) calls itself isn't settled by its callers.
        self.initializer_only
            .borrow_mut()
            .insert(key.clone(), false);
        let only = {
            let described = method.get();
            !described.is_cctor()
                && !described.flags.contains(MethodFlags::Virtual)
                && Some(method) != self.entry_point.as_ref()
                && !(self.externally_callable)(method)
        } && self.uses.get(method).is_none_or(|uses| {
            uses.iter()
                .all(|found| found.is_call && self.runs_only_while_initializing(&found.user, owner))
        });
        self.initializer_only.borrow_mut().insert(key, only);
        only
    }

    /// The types whose initialization a write to `field` (or through it) in
    /// `writer` may be part of, other than the field's own and the module's:
    /// initializing such a type does more than assign its own statics, so
    /// when it first runs is observable.
    pub(super) fn initializations_writing_elsewhere(
        &self,
        writer: &Entry<Method>,
        field: &Entry<Field>,
    ) -> Vec<Entry<TypeDef>> {
        let owner = field.get().declaring_type.upgrade();
        self.in_progress
            .get(writer)
            .into_iter()
            .flatten()
            .filter(|initializing| {
                Some(*initializing) != owner.as_ref()
                    && Some(*initializing) != self.module_type.as_ref()
            })
            .cloned()
            .collect()
    }

    /// Whether a read of `field` in `reader` may run before the field holds
    /// its final value: `reader` may run while the field's initializer does.
    pub(super) fn may_read_early(&self, reader: &Entry<Method>, field: &Entry<Field>) -> bool {
        field
            .get()
            .declaring_type
            .upgrade()
            .is_none_or(|owner| self.may_run_while_initializing(reader, &owner))
    }

    /// Whether `method` may run while `owner`'s statics, or the module's, are
    /// being initialized.
    pub(super) fn may_run_while_initializing(
        &self,
        method: &Entry<Method>,
        owner: &Entry<TypeDef>,
    ) -> bool {
        self.in_progress.get(method).is_some_and(|types| {
            types.contains(owner)
                || self
                    .module_type
                    .as_ref()
                    .is_some_and(|module_type| types.contains(module_type))
        })
    }
}

/// The methods running `initializer` may enter, itself included: those its
/// body and theirs name, and, once one of them makes a call whose target is
/// chosen at run time, every method such a call could reach
/// (`dispatch_targets`: the virtual methods and those a delegate is made from).
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
fn entered_by(
    initializer: &Entry<Method>,
    dispatch_targets: &HashSet<Entry<Method>>,
) -> HashSet<Entry<Method>> {
    let mut entered = HashSet::from([initializer.clone()]);
    let mut pending = vec![initializer.clone()];
    let mut dispatched = false;
    while let Some(method) = pending.pop() {
        let method = method.get();
        let Some(body) = method.body.as_ref() else {
            continue;
        };
        for instruction in &body.instructions {
            let dispatches = matches!(
                instruction.opcode,
                OpCode::Callvirt | OpCode::Calli | OpCode::Constrained
            );
            if dispatches && !dispatched {
                dispatched = true;
                for target in dispatch_targets {
                    if entered.insert(target.clone()) {
                        pending.push(target.clone());
                    }
                }
            }
            let Operand::Token(token) = &instruction.operand else {
                continue;
            };
            // Taking a method's address doesn't enter it; invoking the
            // delegate made from it is a dispatch.
            if matches!(instruction.opcode, OpCode::Ldftn | OpCode::Ldvirtftn) {
                continue;
            }
            if let Some(callee) = interp::callee_method(token) {
                if entered.insert(callee.clone()) {
                    pending.push(callee);
                }
            }
        }
    }
    entered
}
