//! What a run did with static state: the fields it read and the types it
//! used, kept in [`VmReport::statics`](super::VmReport::statics) for a run
//! that asks ([`VmOptions::record_statics`](super::VmOptions::record_statics)).
//!
//! It answers, for one run, what a walk of the call graph answers for every
//! run: which statics a call's value may depend on, and which type
//! initializers the call needs to have run.

use hao::dotnet::entries::{Entry, TypeDef};
use hao::dotnet::signature::TypeSig;

use super::StaticField;

/// The static fields a run read and the types it used.
///
/// ```
/// use hao::dotnet::il::Emitter;
/// use hao::prelude::*;
/// use hao_vm::{Run, StaticField, StaticStore, Value, VmOptions};
///
/// // static int Level;   static int Get() => Level;
/// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
/// let holder = module.add_static_class("Demo", "Holder").unwrap();
/// let level = holder.add_field(Field::new(
///     FieldFlags::Public | FieldFlags::Static,
///     "Level",
///     FieldSig::new(TypeSig::INT32),
/// ));
/// let read = level.clone();
/// let get = holder.add_method(
///     Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![]))
///         .with_body(Emitter::build(move |e| {
///             e.ldsfld(read).ret();
///         })),
/// );
/// let mut statics = StaticStore::new();
/// statics.set(&level, Value::I32(3));
///
/// let options = VmOptions { record_statics: true, ..VmOptions::default() };
/// let (value, report) = Run::method(&get)
///     .statics(&mut statics)
///     .options(options)
///     .reported()
///     .unwrap();
/// assert_eq!(value, Some(Value::I32(3)));
/// let used = report.statics.unwrap();
/// assert_eq!(used.read, [StaticField::new(level)]);
/// assert_eq!(used.types[0].ty, holder);
/// ```
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StaticsUsed {
    /// Every static field the run read, each once, in the order first read:
    /// by `ldsfld`, by taking its address (`ldsflda`), or through an address
    /// of it. A read the run's [`Purity`](crate::Purity) refused is listed
    /// too. Fields of other assemblies the host doesn't resolve aren't.
    pub read: Vec<StaticField>,
    /// Every type the run used in a way that initializes it in .NET (a
    /// static field of it read or written, a method of it run), each
    /// instantiation once, in the order first used, with where its
    /// initialization stood then.
    pub types: Vec<TypeUsed>,
}

/// A type a run used (see [`StaticsUsed::types`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeUsed {
    /// The type's definition.
    pub ty: Entry<TypeDef>,
    /// Its type arguments; empty when it isn't generic.
    pub type_args: Vec<TypeSig>,
    /// Where its initialization stood when the run first used it.
    pub initialization: Initialization,
}

/// Where a type's initialization stood in the run's
/// [`StaticStore`](crate::StaticStore) when the run first used the type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Initialization {
    /// It had started before: in an earlier run on the store, or marked by
    /// the caller.
    Earlier,
    /// This run started it
    /// ([`VmOptions::init_types`](super::VmOptions::init_types)): the type's
    /// static constructor, if it has one, ran as part of the run.
    ByThisRun,
    /// It hadn't started and the run didn't start it: the run doesn't
    /// initialize types, or the call-depth limit kept it from doing so. The
    /// type's statics hold only what the caller put in the store.
    NotStarted,
}

impl StaticsUsed {
    pub(crate) fn record_read(&mut self, field: &StaticField) {
        if !self.read.contains(field) {
            self.read.push(field.clone());
        }
    }

    /// Whether `ty` under `type_args` is already listed.
    pub(crate) fn lists_type(&self, ty: &Entry<TypeDef>, type_args: &[TypeSig]) -> bool {
        self.types
            .iter()
            .any(|used| used.ty == *ty && used.type_args == type_args)
    }

    pub(crate) fn record_type(
        &mut self,
        ty: &Entry<TypeDef>,
        type_args: &[TypeSig],
        initialization: Initialization,
    ) {
        self.types.push(TypeUsed {
            ty: ty.clone(),
            type_args: type_args.to_vec(),
            initialization,
        });
    }
}
