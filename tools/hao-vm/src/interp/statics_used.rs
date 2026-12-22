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
    /// initialization stood then and [how](TypeUsed::uses) it was used.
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
    /// Every way the run used it.
    pub uses: TypeUses,
}

/// The ways a run used a type (see [`TypeUsed::uses`]): each is one that
/// initializes the type in .NET. A type marked `beforefieldinit` is
/// initialized by an access to one of its static fields and not by a call,
/// so which way it was used says whether the run is what initializes it.
///
/// ```
/// use hao::dotnet::il::Emitter;
/// use hao::prelude::*;
/// use hao_vm::{Run, TypeUses, VmOptions};
///
/// // static class Holder { static int Level; static int Get() => Level; }
/// // static class Caller { static int Ask() => Holder.Get(); }
/// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
/// let holder = module.add_static_class("Demo", "Holder").unwrap();
/// let level = holder.add_field(Field::new(
///     FieldFlags::Public | FieldFlags::Static,
///     "Level",
///     FieldSig::new(TypeSig::INT32),
/// ));
/// let int = || MethodSig::new_static(TypeSig::INT32, vec![]);
/// let get = holder.add_method(Method::public_static("Get", int()).with_body(
///     Emitter::build(move |e| {
///         e.ldsfld(level).ret();
///     }),
/// ));
/// let caller = module.add_static_class("Demo", "Caller").unwrap();
/// let ask = caller.add_method(Method::public_static("Ask", int()).with_body(
///     Emitter::build(move |e| {
///         e.call(get).ret();
///     }),
/// ));
///
/// let options = VmOptions { record_statics: true, ..VmOptions::default() };
/// let (_, report) = Run::method(&ask).options(options).reported().unwrap();
/// let used = report.statics.unwrap();
/// let entered = TypeUses { method_entered: true, ..TypeUses::default() };
/// assert_eq!((&used.types[0].ty, used.types[0].uses), (&caller, entered));
/// let entered_and_read = TypeUses { static_accessed: true, ..entered };
/// assert_eq!((&used.types[1].ty, used.types[1].uses), (&holder, entered_and_read));
/// ```
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TypeUses {
    /// A method of it was entered: a static or instance method, or a
    /// constructor. Its static constructor run to initialize it isn't one.
    pub method_entered: bool,
    /// A static field of it was read or written, or had its address taken.
    pub static_accessed: bool,
    /// An instance of it was created: `newobj` ran one of its constructors,
    /// which is also a [method entered](Self::method_entered).
    pub instance_created: bool,
}

impl TypeUses {
    /// A method entered by a call.
    pub(crate) const METHOD_ENTERED: Self = Self {
        method_entered: true,
        static_accessed: false,
        instance_created: false,
    };
    /// A static field read, written or addressed.
    pub(crate) const STATIC_ACCESSED: Self = Self {
        method_entered: false,
        static_accessed: true,
        instance_created: false,
    };
    /// A constructor entered by `newobj`.
    pub(crate) const INSTANCE_CREATED: Self = Self {
        method_entered: true,
        static_accessed: false,
        instance_created: true,
    };

    fn add(&mut self, more: Self) {
        self.method_entered |= more.method_entered;
        self.static_accessed |= more.static_accessed;
        self.instance_created |= more.instance_created;
    }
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

    /// Records a use of `ty` under `type_args`: added to the type's entry,
    /// or to a new one with what `initialization` gives.
    pub(crate) fn record_type_use(
        &mut self,
        ty: &Entry<TypeDef>,
        type_args: &[TypeSig],
        uses: TypeUses,
        initialization: impl FnOnce() -> Initialization,
    ) {
        let listed = self
            .types
            .iter_mut()
            .find(|used| used.ty == *ty && used.type_args == type_args);
        match listed {
            Some(used) => used.uses.add(uses),
            None => self.types.push(TypeUsed {
                ty: ty.clone(),
                type_args: type_args.to_vec(),
                initialization: initialization(),
                uses,
            }),
        }
    }
}
