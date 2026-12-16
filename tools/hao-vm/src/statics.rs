//! Static fields: the store a run reads and writes them in, shared across runs.

use std::collections::{HashMap, HashSet};

use hao::dotnet::entries::{Entry, Field, TypeDef};

use crate::interp::{is_interpretable_with_statics, run, VmOptions, VmReport};
use crate::value::{zero_default, Value};

/// A shared static-field store: each static's value, matched by the field's
/// identity, and the types whose static constructor has run. Threaded across
/// runs so one method's `stsfld` is visible to another's `ldsfld` (a decoder
/// populating a buffer that a decrypter later reads).
///
/// Statics are keyed by their FieldDef, so the instantiations of a generic
/// type (`Guard<int>.K`, `Guard<string>.K`) share one value.
///
/// Both maps key on the entry's pointer identity (`Entry` hashes/compares by
/// pointer): lookups are O(1), so the per-method `ldsfld` folding and the
/// 16-pass `.cctor` fixpoint don't degrade to O(S²) over the static count.
#[derive(Debug, Clone, Default)]
pub struct StaticStore {
    fields: HashMap<Entry<Field>, Value>,
    initialized: HashSet<Entry<TypeDef>>,
}

impl StaticStore {
    /// An empty store: every static unknown, no type initialized.
    pub fn new() -> Self {
        Self::default()
    }

    /// The value of static `field`. A field present in the store reads as its
    /// stored value. A field *absent* from the store reads as its CLR
    /// zero-initialized default (`0`/`0.0`/`null`) once its declaring type has
    /// been initialized — a `.cctor` that ran without writing it leaves it
    /// implicit-zero, as the runtime guarantees (e.g. an `int` stack pointer).
    /// Before the type is initialized the value is genuinely unknown (a `.cctor`
    /// may set it), so it reads as `Unknown` — never a fabricated zero.
    pub fn get(&self, field: &Entry<Field>) -> Value {
        if let Some(v) = self.fields.get(field) {
            return v.clone();
        }
        let fd = field.get();
        match fd.declaring_type.upgrade() {
            Some(ty) if self.is_initialized(&ty) => zero_default(&fd.signature.ty),
            _ => Value::Unknown,
        }
    }

    /// Sets static `field` to `value`.
    pub fn set(&mut self, field: &Entry<Field>, value: Value) {
        match self.fields.get_mut(field) {
            Some(slot) => *slot = value,
            None => {
                self.fields.insert(field.clone(), value);
            }
        }
    }

    /// Every static written so far, with its value.
    pub fn iter(&self) -> impl Iterator<Item = (&Entry<Field>, &Value)> {
        self.fields.iter()
    }

    /// Whether type `ty`'s initialization has started in this store (its
    /// static constructor has run, or is running).
    pub fn is_initialized(&self, ty: &Entry<TypeDef>) -> bool {
        self.initialized.contains(ty)
    }

    /// Records type `ty` as initialized, so its static constructor doesn't
    /// run again against this store.
    pub fn mark_initialized(&mut self, ty: &Entry<TypeDef>) {
        self.initialized.insert(ty.clone());
    }
}

/// Runs type `ty`'s static constructor against `statics` if the run
/// initializes types ([`VmOptions::init_types`]) and this store hasn't
/// started `ty`'s initialization yet.
///
/// The type is marked first: as in ECMA-335 (§II.10.5.3.2), an access to it
/// while its constructor runs (directly or through what it calls) sees the
/// partly initialized type rather than starting again. What the constructor
/// wrote stays in the store even if it couldn't run to the end, as a failed
/// type initializer leaves .NET's statics.
pub(crate) fn ensure_init(
    ty: &Entry<TypeDef>,
    statics: &mut StaticStore,
    opts: VmOptions<'_>,
    depth: usize,
    report: &mut VmReport,
) {
    if !opts.init_types || statics.is_initialized(ty) {
        return;
    }
    if depth >= opts.limits.call_depth {
        report.limit_hit = Some(crate::interp::Limit::CallDepth);
        return;
    }
    statics.mark_initialized(ty);
    let cctor = ty
        .get()
        .methods
        .iter()
        .find(|m| m.get().is_cctor())
        .cloned();
    let Some(cctor) = cctor else {
        return;
    };
    // Hold the method borrowed and pass `&body` into `run` rather than deep-cloning
    // the whole `MethodBody` on every type initialization (mirrors `invoke`); `run`
    // clones lazily only under a debugger, and its own re-borrow of this cctor is a
    // shared borrow that coexists with this one.
    let m = cctor.get();
    if let Some(body) = m.body.as_ref().filter(|b| is_interpretable_with_statics(b)) {
        run(Some(&cctor), body, &[], opts, statics, depth + 1, report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::run_method_explained_with;
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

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
        let value = run_method_explained_with(&run, &[], &mut statics, init()).unwrap();
        assert_eq!(value, Value::I32(10));
        assert!(statics.is_initialized(&pool) && statics.is_initialized(&guard));

        // Off (the default), the statics are only what the caller wrote.
        let off =
            run_method_explained_with(&run, &[], &mut StaticStore::new(), VmOptions::default());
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
            let value = run_method_explained_with(&run, &[], &mut statics, init()).unwrap();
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
        let value = run_method_explained_with(&run, &[], &mut StaticStore::new(), init()).unwrap();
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
        let value = run_method_explained_with(&run, &[], &mut statics, init()).unwrap();
        assert_eq!(value, Value::I32(0));
        assert_eq!(statics.get(&base), Value::I32(100));

        // Off (the default), `Vm` is never initialized, so `Sp` stays `Unknown`
        // (we must not fabricate a zero a `.cctor` might have overwritten) and the
        // run can't fold.
        let off =
            run_method_explained_with(&run, &[], &mut StaticStore::new(), VmOptions::default());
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
        let value = run_method_explained_with(&run, &[], &mut statics, init()).unwrap();
        assert_eq!(value, Value::I32((1..=200).sum()));
        assert!(statics.is_initialized(&acc));
    }
}
