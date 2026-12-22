//! Static fields: the store a run reads and writes them in, shared across runs.

use std::collections::{HashMap, HashSet};

use hao::dotnet::entries::{Entry, Field, TypeDef};
use hao::dotnet::signature::TypeSig;

use crate::interp::{
    interpretable, run_initializer, InitOutcome, Initialization, Instantiation, RunCtx,
};
use hao::prelude::well_known::SystemType;

use crate::intrinsics::exceptions;
use crate::value::{zero_default, Value};

/// A static field of one instantiation of its declaring type: `Guard<int>.K`
/// is `K` with type arguments `[int]`, and a different field from
/// `Guard<string>.K`. A field of a type that isn't generic has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticField {
    /// The field's definition.
    pub field: Entry<Field>,
    /// The declaring type's type arguments; empty when it isn't generic.
    pub type_args: Vec<TypeSig>,
}

impl StaticField {
    /// `field` of a type that isn't generic.
    pub fn new(field: Entry<Field>) -> Self {
        Self::in_instantiation(field, Vec::new())
    }

    /// `field` of the declaring type instantiated with `type_args`.
    pub fn in_instantiation(field: Entry<Field>, type_args: Vec<TypeSig>) -> Self {
        Self { field, type_args }
    }
}

/// How a type initializer failed to complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InitFailure {
    /// The run couldn't follow it to the end: what it would have written is
    /// unknown.
    Stopped,
    /// It threw: in .NET every later use of the type throws
    /// `TypeInitializationException`.
    Threw,
}

/// A shared static-field store: each static's value, matched by the field's
/// identity and its declaring type's instantiation, and the types (per
/// instantiation) whose static constructor has run. Threaded across runs so
/// one method's `stsfld` is visible to another's `ldsfld` (a decoder
/// populating a buffer that a decrypter later reads).
///
/// Each instantiation of a generic type has statics of its own:
/// `Guard<int>.K` and `Guard<string>.K` are two values, and `Guard<int>`'s
/// static constructor runs apart from `Guard<string>`'s.
///
/// A type that isn't generic keys on the entry's pointer identity (`Entry`
/// hashes/compares by pointer): lookups are O(1), so the per-method `ldsfld`
/// folding and the 16-pass `.cctor` fixpoint don't degrade to O(S²) over the
/// static count. A generic type's instantiations of a field are searched in
/// a list of their own.
#[derive(Debug, Clone, Default)]
pub struct StaticStore {
    fields: HashMap<Entry<Field>, Value>,
    initialized: HashSet<Entry<TypeDef>>,
    generic_fields: HashMap<Entry<Field>, Vec<(Vec<TypeSig>, Value)>>,
    generic_initialized: HashMap<Entry<TypeDef>, Vec<Vec<TypeSig>>>,
    /// The type initializations (per instantiation) that didn't complete.
    failed: HashMap<Entry<TypeDef>, Vec<(Vec<TypeSig>, InitFailure)>>,
    /// How many `Guid.NewGuid` calls the runs sharing this store made: like
    /// the statics, process state.
    guids_made: u64,
}

impl StaticStore {
    /// An empty store: every static unknown, no type initialized.
    pub fn new() -> Self {
        Self::default()
    }

    /// The sequence number of the next `Guid.NewGuid`, counting from 0.
    pub(crate) fn next_guid_sequence(&mut self) -> u64 {
        let sequence = self.guids_made;
        self.guids_made += 1;
        sequence
    }

    /// The value of static `field` of a type that isn't generic (see
    /// [`get_in`](Self::get_in)).
    pub fn get(&self, field: &Entry<Field>) -> Value {
        self.get_in(field, &[])
    }

    /// The value of static `field` in the instantiation of its declaring type
    /// with `type_args`. A field present in the store reads as its stored
    /// value. A field *absent* from the store reads as its CLR
    /// zero-initialized default (`0`/`0.0`/`null`) once its declaring type has
    /// been initialized — a `.cctor` that ran without writing it leaves it
    /// implicit-zero, as the runtime guarantees (e.g. an `int` stack pointer).
    /// Before the type is initialized the value is genuinely unknown (a `.cctor`
    /// may set it), so it reads as `Unknown` — never a fabricated zero.
    pub fn get_in(&self, field: &Entry<Field>, type_args: &[TypeSig]) -> Value {
        let stored = if type_args.is_empty() {
            self.fields.get(field)
        } else {
            self.generic_fields
                .get(field)
                .and_then(|list| list.iter().find(|(args, _)| args == type_args))
                .map(|(_, value)| value)
        };
        if let Some(v) = stored {
            return v.clone();
        }
        let fd = field.get();
        match fd.declaring_type.upgrade() {
            Some(ty)
                if self.is_initialized_in(&ty, type_args)
                    && !self.initializer_failed_in(&ty, type_args) =>
            {
                zero_default(&fd.signature.ty.instantiate(type_args, &[]))
            }
            _ => Value::Unknown,
        }
    }

    /// Sets static `field` of a type that isn't generic to `value` (see
    /// [`set_in`](Self::set_in)).
    pub fn set(&mut self, field: &Entry<Field>, value: Value) {
        self.set_in(field, &[], value)
    }

    /// Sets static `field` in the instantiation of its declaring type with
    /// `type_args` to `value`, as the field's type holds it (an `int32`
    /// stored to a `byte` static keeps its low byte).
    ///
    /// Inside a run that may not write statics (a
    /// [`Purity::ArgumentsOnly`](crate::Purity::ArgumentsOnly) run, or one
    /// with no store of its own to keep them) the store is left unchanged
    /// and the run stops, unless it is initializing the field's type.
    pub fn set_in(&mut self, field: &Entry<Field>, type_args: &[TypeSig], value: Value) {
        if !crate::provenance::may_write_static(field) {
            return;
        }
        let value = {
            let declared = &field.get().signature.ty;
            if declared.is_open() {
                crate::storage::stored_as(value, &declared.instantiate(type_args, &[]))
            } else {
                crate::storage::stored_as(value, declared)
            }
        };
        if type_args.is_empty() {
            match self.fields.get_mut(field) {
                Some(slot) => *slot = value,
                None => {
                    self.fields.insert(field.clone(), value);
                }
            }
            return;
        }
        let list = self.generic_fields.entry(field.clone()).or_default();
        match list.iter_mut().find(|(args, _)| args == type_args) {
            Some((_, slot)) => *slot = value,
            None => list.push((type_args.to_vec(), value)),
        }
    }

    /// The value of a static field (see [`get_in`](Self::get_in)).
    pub fn get_field(&self, field: &StaticField) -> Value {
        self.get_in(&field.field, &field.type_args)
    }

    /// Sets a static field (see [`set_in`](Self::set_in)).
    pub fn set_field(&mut self, field: &StaticField, value: Value) {
        self.set_in(&field.field, &field.type_args, value)
    }

    /// Every static written so far: the field, its declaring type's type
    /// arguments (empty when it isn't generic) and its value.
    pub fn iter(&self) -> impl Iterator<Item = (&Entry<Field>, &[TypeSig], &Value)> {
        let plain = self.fields.iter().map(|(f, v)| (f, &[][..], v));
        let generic = self
            .generic_fields
            .iter()
            .flat_map(|(f, list)| list.iter().map(move |(args, v)| (f, &args[..], v)));
        plain.chain(generic)
    }

    /// Whether type `ty`'s initialization has started in this store (its
    /// static constructor has run, or is running).
    pub fn is_initialized(&self, ty: &Entry<TypeDef>) -> bool {
        self.is_initialized_in(ty, &[])
    }

    /// Whether the initialization of `ty` instantiated with `type_args` has
    /// started in this store.
    pub fn is_initialized_in(&self, ty: &Entry<TypeDef>, type_args: &[TypeSig]) -> bool {
        if type_args.is_empty() {
            return self.initialized.contains(ty);
        }
        self.generic_initialized
            .get(ty)
            .is_some_and(|list| list.iter().any(|args| args == type_args))
    }

    /// Whether the initialization of `ty` instantiated with `type_args` ran
    /// and failed: its static constructor threw, or the run couldn't follow it
    /// to the end (or couldn't run it at all). A static of such a type that
    /// no one wrote reads as `Unknown`, not as its zero.
    pub fn initializer_failed_in(&self, ty: &Entry<TypeDef>, type_args: &[TypeSig]) -> bool {
        self.init_failure(ty, type_args).is_some()
    }

    pub(crate) fn init_failure(
        &self,
        ty: &Entry<TypeDef>,
        type_args: &[TypeSig],
    ) -> Option<InitFailure> {
        self.failed
            .get(ty)?
            .iter()
            .find(|(args, _)| args == type_args)
            .map(|(_, failure)| *failure)
    }

    fn mark_failed_in(&mut self, ty: &Entry<TypeDef>, type_args: &[TypeSig], failure: InitFailure) {
        let list = self.failed.entry(ty.clone()).or_default();
        match list.iter_mut().find(|(args, _)| args == type_args) {
            Some((_, slot)) => *slot = failure,
            None => list.push((type_args.to_vec(), failure)),
        }
    }

    /// Records type `ty` as initialized, so its static constructor doesn't
    /// run again against this store.
    pub fn mark_initialized(&mut self, ty: &Entry<TypeDef>) {
        self.mark_initialized_in(ty, &[])
    }

    /// Records `ty` instantiated with `type_args` as initialized.
    pub fn mark_initialized_in(&mut self, ty: &Entry<TypeDef>, type_args: &[TypeSig]) {
        if type_args.is_empty() {
            self.initialized.insert(ty.clone());
        } else if !self.is_initialized_in(ty, type_args) {
            self.generic_initialized
                .entry(ty.clone())
                .or_default()
                .push(type_args.to_vec());
        }
    }
}

/// Runs the static constructor of `ty` instantiated with `type_args` against
/// `statics` if the run initializes types ([`VmOptions::init_types`](crate::VmOptions::init_types)) and
/// this store hasn't started that initialization yet. The constructor runs
/// under the instantiation, so its `!0` is `type_args[0]`.
///
/// The type is marked first: as in ECMA-335 (§II.10.5.3.2), an access to it
/// while its constructor runs (directly or through what it calls) sees the
/// partly initialized type rather than starting again. What the constructor
/// wrote stays in the store even if it couldn't run to the end, as a failed
/// type initializer leaves .NET's statics; what it didn't write reads as
/// `Unknown` (see [`StaticStore::initializer_failed_in`]).
///
/// When the type's initializer threw, now or on an earlier use, every use of
/// the type throws `TypeInitializationException`, as in .NET: the result is
/// [`TypeInit::Threw`] with that exception, which the caller throws.
pub(crate) fn ensure_init(
    ty: &Entry<TypeDef>,
    type_args: &[TypeSig],
    run: &mut RunCtx<'_, '_>,
    depth: usize,
) -> TypeInit {
    let opts = run.opts;
    let statics = &mut *run.statics;
    let started = statics.is_initialized_in(ty, type_args);
    let starts = !started && opts.init_types && depth < opts.limits.call_depth;
    if let Some(used) = run.report.statics.as_mut() {
        if !used.lists_type(ty, type_args) {
            let initialization = match (started, starts) {
                (true, _) => Initialization::Earlier,
                (false, true) => Initialization::ByThisRun,
                (false, false) => Initialization::NotStarted,
            };
            used.record_type(ty, type_args, initialization);
        }
    }
    if !opts.init_types {
        return TypeInit::Ready;
    }
    if started {
        return match statics.init_failure(ty, type_args) {
            Some(InitFailure::Threw) => TypeInit::threw(ty, type_args),
            Some(InitFailure::Stopped) | None => TypeInit::Ready,
        };
    }
    if !starts {
        run.report.limit_hit = Some(crate::interp::Limit::CallDepth);
        return TypeInit::Stopped;
    }
    statics.mark_initialized_in(ty, type_args);
    let cctor = ty
        .get()
        .methods
        .iter()
        .find(|m| m.get().is_cctor())
        .cloned();
    let Some(cctor) = cctor else {
        return TypeInit::Ready;
    };
    // Hold the method borrowed and pass `&body` into the run rather than
    // deep-cloning the whole `MethodBody` on every type initialization; the
    // run clones lazily only under a debugger, and its own re-borrow of this
    // cctor is a shared borrow that coexists with this one.
    let m = cctor.get();
    let Some(body) = m
        .body
        .as_ref()
        .filter(|b| interpretable(b, true, run.opts.host.external))
    else {
        statics.mark_failed_in(ty, type_args, InitFailure::Stopped);
        return TypeInit::Ready;
    };
    let generics = Instantiation::new(type_args.to_vec(), Vec::new());
    crate::provenance::initializer_started(ty);
    let outcome = run_initializer(&cctor, body, generics, run, depth + 1);
    crate::provenance::initializer_done();
    match outcome {
        InitOutcome::Completed => TypeInit::Ready,
        InitOutcome::Stopped => {
            run.statics
                .mark_failed_in(ty, type_args, InitFailure::Stopped);
            TypeInit::Ready
        }
        InitOutcome::Threw => {
            run.statics
                .mark_failed_in(ty, type_args, InitFailure::Threw);
            TypeInit::threw(ty, type_args)
        }
    }
}

/// Whether a type can be used once [`ensure_init`] has run its initializer.
#[derive(Debug)]
pub(crate) enum TypeInit {
    /// The type is initialized, or its initializer is still running, or the
    /// run couldn't follow it (its unwritten statics then read as `Unknown`).
    Ready,
    /// Its initializer threw: the use throws this
    /// `TypeInitializationException`.
    Threw(Value),
    /// Its initializer would run deeper than the call-depth limit allows:
    /// the run stops, with the limit recorded in its report.
    Stopped,
}

impl TypeInit {
    /// The `TypeInitializationException` a use of `ty` throws. Its message
    /// names the type, as .NET's does, for a type that is neither nested nor
    /// instantiated; otherwise it is left as the default message.
    fn threw(ty: &Entry<TypeDef>, type_args: &[TypeSig]) -> TypeInit {
        let definition = ty.get();
        let exception = if type_args.is_empty() && definition.declaring_type.upgrade().is_none() {
            exceptions::with_message(
                SystemType::TypeInitializationException,
                &format!(
                    "The type initializer for '{}' threw an exception.",
                    definition.full_name()
                ),
            )
        } else {
            exceptions::runtime(SystemType::TypeInitializationException)
        };
        TypeInit::Threw(exception)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::{Run, VmOptions};
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    #[test]
    fn each_instantiation_is_its_own_static() {
        let mut module = Module::new("St", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let guard = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "St",
            "Guard`1",
            Some(object),
        ));
        guard.add_generic_param(GenericParam::new(0, "T"));
        let field = guard.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "Last",
            FieldSig {
                ty: TypeSig::Var(0),
            },
        ));
        let mut statics = StaticStore::new();
        statics.set_in(&field, &[TypeSig::INT32], Value::I32(1));
        statics.set_in(&field, &[TypeSig::STRING], Value::Null);
        statics.set_in(&field, &[TypeSig::INT32], Value::I32(2));
        assert_eq!(statics.get_in(&field, &[TypeSig::INT32]), Value::I32(2));
        assert_eq!(statics.get_in(&field, &[TypeSig::STRING]), Value::Null);
        assert_eq!(statics.get(&field), Value::Unknown);
        assert_eq!(statics.iter().count(), 2);

        // An initialized instantiation's unwritten static is its own zero.
        statics.mark_initialized_in(&guard, &[TypeSig::INT64]);
        assert!(statics.is_initialized_in(&guard, &[TypeSig::INT64]));
        assert!(!statics.is_initialized(&guard));
        assert_eq!(statics.get_in(&field, &[TypeSig::INT64]), Value::I64(0));
        let field = StaticField::in_instantiation(field, vec![TypeSig::INT64]);
        statics.set_field(&field, Value::I64(7));
        assert_eq!(statics.get_field(&field), Value::I64(7));
    }

    #[test]
    fn statics_and_initialized_types() {
        let mut module = Module::new("St", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("St", "Holder").unwrap();
        let field = holder.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            "S",
            FieldSig { ty: TypeSig::INT32 },
        ));
        let mut statics = StaticStore::new();
        assert_eq!(statics.get(&field), Value::Unknown);
        statics.set(&field, Value::I32(1));
        statics.set(&field, Value::I32(2));
        assert_eq!(statics.get(&field), Value::I32(2));
        assert_eq!(statics.iter().count(), 1);

        assert!(!statics.is_initialized(&holder));
        statics.mark_initialized(&holder);
        statics.mark_initialized(&holder);
        assert!(statics.is_initialized(&holder));
        assert_eq!(statics.initialized.len(), 1);
    }

    #[test]
    fn many_distinct_statics_keep_their_own_value() {
        // Each of many distinct fields keeps its own value, read back by pointer
        // identity — the map keying that replaces the old O(S) linear scans.
        let mut module = Module::new("St", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("St", "Holder").unwrap();
        let count = 1000;
        let fields: Vec<Entry<Field>> = (0..count)
            .map(|i| {
                holder.add_field(Field::new(
                    FieldFlags::Public | FieldFlags::Static,
                    format!("S{i}"),
                    FieldSig { ty: TypeSig::INT32 },
                ))
            })
            .collect();

        let mut statics = StaticStore::new();
        // Distinct fields are all absent and (uninitialized type) read as Unknown.
        for f in &fields {
            assert_eq!(statics.get(f), Value::Unknown);
        }
        for (i, f) in fields.iter().enumerate() {
            statics.set(f, Value::I32(i as i32));
        }
        assert_eq!(statics.iter().count(), count);
        for (i, f) in fields.iter().enumerate() {
            assert_eq!(statics.get(f), Value::I32(i as i32));
        }
        // Overwriting one slot touches only that field, not its neighbours.
        statics.set(&fields[500], Value::I32(-1));
        assert_eq!(statics.get(&fields[500]), Value::I32(-1));
        assert_eq!(statics.get(&fields[499]), Value::I32(499));
        assert_eq!(statics.iter().count(), count);
    }

    /// A static class `name` with an int static per `fields` (an `int[]` one
    /// when the name ends in `s`).
    fn class(
        module: &mut Module,
        name: &str,
        fields: &[&str],
    ) -> (Entry<TypeDef>, Vec<Entry<Field>>) {
        let ty = module.add_static_class("T", name).unwrap();
        let fields = fields
            .iter()
            .map(|f| {
                let sig = if f.ends_with('s') {
                    TypeSig::sz_array(TypeSig::INT32)
                } else {
                    TypeSig::INT32
                };
                ty.add_field(Field::new(
                    FieldFlags::Public | FieldFlags::Static,
                    *f,
                    FieldSig { ty: sig },
                ))
            })
            .collect();
        (ty, fields)
    }

    /// Gives `ty` a `.cctor` of what `build` emits.
    fn add_cctor(ty: &Entry<TypeDef>, build: impl FnOnce(&mut Emitter)) {
        ty.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
            build(e);
            e.ret();
        })));
    }

    /// `static int Run() { return <read>; }` on a class of its own.
    fn reader(module: &mut Module, read: impl FnOnce(&mut Emitter)) -> Entry<Method> {
        let app = module.add_static_class("T", "App").unwrap();
        app.add_method(
            Method::public_static("Run", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    read(e);
                    e.ret();
                }),
            ),
        )
    }

    fn init<'a>() -> VmOptions<'a> {
        VmOptions {
            init_types: true,
            ..VmOptions::default()
        }
    }

    #[test]
    fn a_type_initializes_on_first_use() {
        // Pool.Values = new int[2] { _, 9 };  Guard.K = Pool.Values[1];
        // Run() => Guard.K + 1, its first use of either type.
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let int32 = module.corlib_type(SystemType::Int32).unwrap();
        let (pool, pf) = class(&mut module, "Pool", &["Values"]);
        let (guard, gf) = class(&mut module, "Guard", &["K"]);
        let values = pf[0].clone();
        add_cctor(&pool, |e| {
            e.ldc_i4(2).newarr(int32).op(OpCode::Dup);
            e.ldc_i4(1).ldc_i4(9).op(OpCode::Stelem_I4);
            e.stsfld(values.clone());
        });
        let k = gf[0].clone();
        add_cctor(&guard, |e| {
            e.ldsfld(values)
                .ldc_i4(1)
                .op(OpCode::Ldelem_I4)
                .stsfld(k.clone());
        });
        let run = reader(&mut module, |e| {
            e.ldsfld(k).ldc_i4(1).op(OpCode::Add);
        });

        let mut statics = StaticStore::new();
        let value = Run::method(&run)
            .statics(&mut statics)
            .options(init())
            .explained()
            .unwrap();
        assert_eq!(value, Value::I32(10));
        assert!(statics.is_initialized(&pool) && statics.is_initialized(&guard));

        // Off (the default), the statics are only what the caller wrote.
        let off = Run::method(&run)
            .statics(&mut StaticStore::new())
            .options(VmOptions::default())
            .explained();
        assert!(off.is_err());
    }

    #[test]
    fn a_type_initializes_once_per_store() {
        // Counter's .cctor: Tally.Count += 1.  Run() => Counter.X; Tally.Count
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let (_, tf) = class(&mut module, "Tally", &["Count"]);
        let (counter, cf) = class(&mut module, "Counter", &["X"]);
        let count = tf[0].clone();
        add_cctor(&counter, |e| {
            e.ldsfld(count.clone()).ldc_i4(1).op(OpCode::Add);
            e.stsfld(count.clone());
        });
        let x = cf[0].clone();
        let run = reader(&mut module, |e| {
            e.ldsfld(x).op(OpCode::Pop).ldsfld(count.clone());
        });

        let mut statics = StaticStore::new();
        statics.set(&count, Value::I32(0));
        for _ in 0..2 {
            let value = Run::method(&run)
                .statics(&mut statics)
                .options(init())
                .explained()
                .unwrap();
            assert_eq!(value, Value::I32(1));
        }
    }

    #[test]
    fn a_constructor_reading_its_own_type_doesnt_start_again() {
        // Self's .cctor: _ = Self.A; Self.A = 5.  Run() => Self.A
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let (this, f) = class(&mut module, "Self", &["A"]);
        let a = f[0].clone();
        add_cctor(&this, |e| {
            e.ldsfld(a.clone()).op(OpCode::Pop);
            e.ldc_i4(5).stsfld(a.clone());
        });
        let run = reader(&mut module, |e| {
            e.ldsfld(a);
        });
        let value = Run::method(&run)
            .statics(&mut StaticStore::new())
            .options(init())
            .explained()
            .unwrap();
        assert_eq!(value, Value::I32(5));
    }

    #[test]
    fn an_initialized_types_unwritten_static_reads_as_zero() {
        // Mirrors hao-obf's `HaoVm::Sp`: the `.cctor` writes `Base` but leaves the
        // `int` static `Sp` unwritten, so after initialization `Sp` is implicit
        // zero. `Run() => Sp` must fold to 0, not `Unknown`.
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let (vm, f) = class(&mut module, "Vm", &["Base", "Sp"]);
        let base = f[0].clone();
        let sp = f[1].clone();
        add_cctor(&vm, |e| {
            e.ldc_i4(100).stsfld(base.clone());
        });
        let run = reader(&mut module, |e| {
            e.ldsfld(sp.clone());
        });

        // With init_types on: reading `Sp` runs `Vm::.cctor` (writing `Base`,
        // marking `Vm` initialized); `Sp` is then a known implicit zero.
        let mut statics = StaticStore::new();
        let value = Run::method(&run)
            .statics(&mut statics)
            .options(init())
            .explained()
            .unwrap();
        assert_eq!(value, Value::I32(0));
        assert_eq!(statics.get(&base), Value::I32(100));

        // Off (the default), `Vm` is never initialized, so `Sp` stays `Unknown`
        // (we must not fabricate a zero a `.cctor` might have overwritten) and the
        // run can't fold.
        let off = Run::method(&run)
            .statics(&mut StaticStore::new())
            .options(VmOptions::default())
            .explained();
        assert!(off.is_err());
    }

    #[test]
    fn a_type_with_a_sizable_cctor_body_still_initializes() {
        // `ensure_init` holds the method borrowed and runs the cctor body by
        // reference instead of deep-cloning it. A cctor with a large body
        // (`Total = 1 + 2 + ... + 200`, ~400 instructions) must still initialize
        // the static to the right value.
        let mut module = Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let (acc, f) = class(&mut module, "Acc", &["Total"]);
        let total = f[0].clone();
        add_cctor(&acc, |e| {
            e.ldc_i4(0);
            for i in 1..=200 {
                e.ldc_i4(i).op(OpCode::Add);
            }
            e.stsfld(total.clone());
        });
        let run = reader(&mut module, |e| {
            e.ldsfld(total.clone());
        });

        let mut statics = StaticStore::new();
        let value = Run::method(&run)
            .statics(&mut statics)
            .options(init())
            .explained()
            .unwrap();
        assert_eq!(value, Value::I32((1..=200).sum()));
        assert!(statics.is_initialized(&acc));
    }
}
