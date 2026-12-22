//! `System.Linq.Enumerable`: deferred `Where`/`Select`/`OrderBy` whose
//! lambdas run as the query is enumerated, and the operators that run it.
//! The expected traces are what .NET 9 prints for the same C#.

use hao::dotnet::il::{Emitter, MemberToken, OpCode};
use hao::prelude::well_known::{
    EnumerableMethod, IEnumerableTMethod, IEnumeratorMethod, IEnumeratorTMethod, ListTMethod,
    SystemType,
};
use hao::prelude::*;
use hao_vm::{Run, StaticStore, Value, VmOptions};

/// A module with a static `List<int> Trace` the lambdas append to, delegate
/// types for them, and the members the tests call.
struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
    trace: Entry<Field>,
    /// `delegate bool Predicate(int)` / `delegate int Function(int)`'s constructors.
    predicate_ctor: Entry<Method>,
    function_ctor: Entry<Method>,
    list_new: MemberToken,
    list_add: MemberToken,
}

fn fixture() -> Fixture {
    let mut module = Module::new("Linq", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let ctor_of = |ty: Entry<TypeDef>| {
        ty.get()
            .methods
            .iter()
            .find(|m| m.get().name == ".ctor")
            .unwrap()
            .clone()
    };
    let predicate = module
        .add_delegate(
            "Linq",
            "Predicate",
            MethodSig::new_instance(TypeSig::BOOL, vec![TypeSig::INT32]),
        )
        .unwrap();
    let function = module
        .add_delegate(
            "Linq",
            "Function",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .unwrap();
    let int = [TypeSig::INT32];
    let list_new = module
        .import_well_known_method_generic(ListTMethod::New, &int, &[])
        .unwrap();
    let list_add = module
        .import_well_known_method_generic(ListTMethod::Add, &int, &[])
        .unwrap();
    let holder = module.add_static_class("Linq", "Holder").unwrap();
    let list_type = module.corlib_type(SystemType::Object).unwrap();
    let trace = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Trace",
        FieldSig {
            ty: TypeSig::Class(list_type),
        },
    ));
    Fixture {
        module,
        holder,
        trace,
        predicate_ctor: ctor_of(predicate),
        function_ctor: ctor_of(function),
        list_new,
        list_add,
    }
}

impl Fixture {
    fn linq(&mut self, method: EnumerableMethod, method_args: &[TypeSig]) -> MemberToken {
        self.module
            .import_well_known_method_generic(method, &[], method_args)
            .unwrap()
    }

    /// `static <ret> name(int x) { Trace.Add(x + traced); <body> }`: a lambda
    /// that records each call.
    fn lambda(
        &self,
        name: &str,
        ret: TypeSig,
        traced: i32,
        body: impl FnOnce(&mut Emitter),
    ) -> Entry<Method> {
        let (trace, add) = (self.trace.clone(), self.list_add.clone());
        let mut emit = Emitter::new();
        emit.ldsfld(trace)
            .ldarg(0)
            .ldc_i4(traced)
            .op(OpCode::Add)
            .callvirt(add);
        body(&mut emit);
        self.holder.add_method(
            Method::public_static(name, MethodSig::new_static(ret, vec![TypeSig::INT32]))
                .with_body(emit.finish()),
        )
    }

    /// `x % 2 == 0`, recording `x`.
    fn even(&self) -> Entry<Method> {
        self.lambda("Even", TypeSig::BOOL, 0, |e| {
            e.ldarg(0)
                .ldc_i4(2)
                .op(OpCode::Rem)
                .ldc_i4(0)
                .op(OpCode::Ceq)
                .ret();
        })
    }

    /// `x * 10`, recording `100 + x`.
    fn tenfold(&self) -> Entry<Method> {
        self.lambda("Tenfold", TypeSig::INT32, 100, |e| {
            e.ldarg(0).ldc_i4(10).op(OpCode::Mul).ret();
        })
    }

    /// `-x`, recording `200 + x`.
    fn negated(&self) -> Entry<Method> {
        self.lambda("Negated", TypeSig::INT32, 200, |e| {
            e.ldarg(0).op(OpCode::Neg).ret();
        })
    }

    /// `static object Entry() { Trace = new List<int>(); <body> }`, run.
    fn run(&self, ret: TypeSig, body: impl FnOnce(&mut Emitter)) -> (Option<Value>, Vec<i32>) {
        let (trace, list_new) = (self.trace.clone(), self.list_new.clone());
        let mut emit = Emitter::new();
        emit.newobj(list_new).stsfld(trace.clone());
        body(&mut emit);
        let entry = self.holder.add_method(
            Method::public_static("Entry", MethodSig::new_static(ret, vec![]))
                .with_body(emit.finish()),
        );
        let mut statics = StaticStore::new();
        let value = Run::method(&entry)
            .statics(&mut statics)
            .options(VmOptions::default())
            .value();
        let trace = statics
            .get(&trace)
            .with_native(|l: &hao_vm::List| l.items.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|v| v.as_i32().unwrap())
            .collect();
        (value, trace)
    }

    /// Pushes `new List<int> { values… }`.
    fn list(&self, e: &mut Emitter, values: &[i32]) {
        e.newobj(self.list_new.clone());
        for v in values {
            e.dup().ldc_i4(*v).callvirt(self.list_add.clone());
        }
    }

    /// Pushes a delegate over `method` made with `ctor`.
    fn delegate(e: &mut Emitter, ctor: &Entry<Method>, method: &Entry<Method>) {
        e.op(OpCode::Ldnull)
            .ldftn(method.clone())
            .newobj(ctor.clone());
    }
}

/// ```csharp
/// var src = new List<int> { 1, 2, 3, 4 };
/// var q = src.Where(Even).Select(Tenfold);
/// src.Add(6);
/// foreach (var v in q) Trace.Add(1000 + v);
/// ```
/// .NET 9: `w1 w2 s2 [20] w3 w4 s4 [40] w6 s6 [60]`.
#[test]
fn a_query_runs_its_lambdas_as_it_is_enumerated() {
    let mut f = fixture();
    let int = [TypeSig::INT32];
    let (where_, select) = (
        f.linq(EnumerableMethod::Where, &int),
        f.linq(EnumerableMethod::Select, &[TypeSig::INT32, TypeSig::INT32]),
    );
    let get_enumerator = f
        .module
        .import_well_known_method_generic(IEnumerableTMethod::GetEnumerator, &int, &[])
        .unwrap();
    let move_next = f
        .module
        .import_well_known_method(IEnumeratorMethod::MoveNext)
        .unwrap();
    let current = f
        .module
        .import_well_known_method_generic(IEnumeratorTMethod::GetCurrent, &int, &[])
        .unwrap();
    let (even, tenfold) = (f.even(), f.tenfold());
    let (trace, add) = (f.trace.clone(), f.list_add.clone());
    let (_, trace) = f.run(TypeSig::VOID, |e| {
        let source = e.declare_local(TypeSig::OBJECT);
        let enumerator = e.declare_local(TypeSig::OBJECT);
        f.list(e, &[1, 2, 3, 4]);
        e.stloc(source).ldloc(source);
        Fixture::delegate(e, &f.predicate_ctor, &even);
        e.call(where_);
        Fixture::delegate(e, &f.function_ctor, &tenfold);
        e.call(select);
        e.ldloc(source).ldc_i4(6).callvirt(add.clone());
        e.callvirt(get_enumerator).stloc(enumerator);
        let (top, done) = (e.label(), e.label());
        e.mark(top);
        e.ldloc(enumerator).callvirt(move_next);
        e.branch(OpCode::Brfalse, done);
        e.ldsfld(trace.clone()).ldloc(enumerator).callvirt(current);
        e.ldc_i4(1000).op(OpCode::Add).callvirt(add.clone());
        e.branch(OpCode::Br, top);
        e.mark(done);
        e.ret();
    });
    assert_eq!(
        trace,
        [1, 2, 102, 1020, 3, 4, 104, 1040, 6, 106, 1060],
        "w1 w2 s2 [20] w3 w4 s4 [40] w6 s6 [60]"
    );
}

/// `new List<int> { 1, 2, 3, 4 }.Where(Even).Select(Tenfold).<terminal>()`.
fn terminal(terminal: EnumerableMethod) -> (Option<Value>, Vec<i32>) {
    let mut f = fixture();
    let int = [TypeSig::INT32];
    let where_ = f.linq(EnumerableMethod::Where, &int);
    let select = f.linq(EnumerableMethod::Select, &[TypeSig::INT32, TypeSig::INT32]);
    let terminal = f.linq(terminal, &int);
    let (even, tenfold) = (f.even(), f.tenfold());
    f.run(TypeSig::OBJECT, |e| {
        f.list(e, &[1, 2, 3, 4]);
        Fixture::delegate(e, &f.predicate_ctor, &even);
        e.call(where_);
        Fixture::delegate(e, &f.function_ctor, &tenfold);
        e.call(select).call(terminal).ret();
    })
}

#[test]
fn operators_run_the_query_as_far_as_they_need() {
    let (value, trace) = terminal(EnumerableMethod::First);
    assert_eq!(value, Some(Value::I32(20)));
    assert_eq!(trace, [1, 2, 102], "First stops at the first match");

    let (value, trace) = terminal(EnumerableMethod::SumInt32);
    assert_eq!(value, Some(Value::I32(60)));
    assert_eq!(trace, [1, 2, 102, 3, 4, 104]);

    let (value, trace) = terminal(EnumerableMethod::Count);
    assert_eq!(value, Some(Value::I32(2)));
    assert_eq!(trace, [1, 2, 102, 3, 4, 104]);

    let (value, _) = terminal(EnumerableMethod::ToList);
    let items = value
        .unwrap()
        .with_native(|l: &hao_vm::List| l.items.clone());
    assert_eq!(items, Some(vec![Value::I32(20), Value::I32(40)]));
}

/// `list.Select(Tenfold).Any()`: with no `Where`, .NET reads only the
/// list's count and never calls the selector.
#[test]
fn any_without_a_filter_runs_no_lambda() {
    let mut f = fixture();
    let int = [TypeSig::INT32];
    let select = f.linq(EnumerableMethod::Select, &[TypeSig::INT32, TypeSig::INT32]);
    let any = f.linq(EnumerableMethod::Any, &int);
    let tenfold = f.tenfold();
    let (value, trace) = f.run(TypeSig::BOOL, |e| {
        f.list(e, &[1, 2]);
        Fixture::delegate(e, &f.function_ctor, &tenfold);
        e.call(select).call(any).ret();
    });
    assert_eq!(value, Some(Value::I32(1)));
    assert_eq!(trace, Vec::<i32>::new());
}

/// `First` of an empty sequence throws; `FirstOrDefault` gives `default`.
#[test]
fn first_of_nothing_throws_and_first_or_default_does_not() {
    let mut f = fixture();
    let int = [TypeSig::INT32];
    let first = f.linq(EnumerableMethod::First, &int);
    let first_or_default = f.linq(EnumerableMethod::FirstOrDefault, &int);
    let invalid_operation = f
        .module
        .corlib_type(SystemType::InvalidOperationException)
        .unwrap();
    let message = f
        .module
        .import_well_known_method(hao::prelude::well_known::ExceptionMethod::GetMessage)
        .unwrap();
    let (value, _) = f.run(TypeSig::STRING, |e| {
        let result = e.declare_local(TypeSig::STRING);
        e.try_catch(
            invalid_operation,
            |e| {
                f.list(e, &[]);
                e.call(first).pop().ldstr("no throw").stloc(result);
            },
            |e| {
                e.callvirt(message).stloc(result);
            },
        );
        e.ldloc(result).ret();
    });
    assert_eq!(
        value,
        Some(Value::Str("Sequence contains no elements".into()))
    );
    let (value, _) = f.run(TypeSig::INT32, |e| {
        f.list(e, &[]);
        e.call(first_or_default).ret();
    });
    assert_eq!(value, Some(Value::I32(0)));
}

/// `new List<int> { 3, 1, 2, 1 }.OrderByDescending(Negated).ToList()`: every
/// key is computed first, then the elements sorted, ties kept in order.
#[test]
fn order_by_computes_every_key_then_sorts_stably() {
    let mut f = fixture();
    let int = [TypeSig::INT32];
    let order = f.linq(
        EnumerableMethod::OrderByDescending,
        &[TypeSig::INT32, TypeSig::INT32],
    );
    let to_list = f.linq(EnumerableMethod::ToList, &int);
    let negated = f.negated();
    let (value, trace) = f.run(TypeSig::OBJECT, |e| {
        f.list(e, &[3, 1, 2, 1]);
        Fixture::delegate(e, &f.function_ctor, &negated);
        e.call(order).call(to_list).ret();
    });
    let items = value
        .unwrap()
        .with_native(|l: &hao_vm::List| l.items.clone());
    let expected = [1, 1, 2, 3].map(Value::I32).to_vec();
    assert_eq!(items, Some(expected));
    assert_eq!(trace, [203, 201, 202, 201]);
}

/// A step of a query over `List<int>`.
#[derive(Clone, Copy)]
enum Step {
    Where,
    Select,
    OrderBy,
    Reverse,
    Skip(i32),
    Take(i32),
    /// A terminal operator with no argument.
    Then(EnumerableMethod),
    /// A terminal operator with an `int` argument.
    ThenWith(EnumerableMethod, i32),
}

/// `new List<int> { values… }` through `steps`; the result and the trace.
fn chain(values: &[i32], steps: &[Step]) -> (Option<Value>, Vec<i32>) {
    let mut f = fixture();
    let int = [TypeSig::INT32];
    let pair = [TypeSig::INT32, TypeSig::INT32];
    let calls: Vec<_> = steps
        .iter()
        .map(|step| match *step {
            Step::Where => (f.linq(EnumerableMethod::Where, &int), Some(f.even()), None),
            Step::Select => (
                f.linq(EnumerableMethod::Select, &pair),
                Some(f.tenfold()),
                None,
            ),
            Step::OrderBy => (
                f.linq(EnumerableMethod::OrderBy, &pair),
                Some(f.negated()),
                None,
            ),
            Step::Reverse => (f.linq(EnumerableMethod::Reverse, &int), None, None),
            Step::Skip(n) => (f.linq(EnumerableMethod::Skip, &int), None, Some(n)),
            Step::Take(n) => (f.linq(EnumerableMethod::Take, &int), None, Some(n)),
            Step::Then(method) => (f.linq(method, &int), None, None),
            Step::ThenWith(method, n) => (f.linq(method, &int), None, Some(n)),
        })
        .collect();
    f.run(TypeSig::OBJECT, |e| {
        f.list(e, values);
        for ((call, lambda, argument), step) in calls.into_iter().zip(steps) {
            if let Some(lambda) = lambda {
                let ctor = match step {
                    Step::Where => &f.predicate_ctor,
                    _ => &f.function_ctor,
                };
                Fixture::delegate(e, ctor, &lambda);
            }
            if let Some(argument) = argument {
                e.ldc_i4(argument);
            }
            e.call(call);
        }
        e.ret();
    })
}

fn items(value: Option<Value>) -> Option<Vec<i32>> {
    value?
        .with_native(|l: &hao_vm::List| l.items.clone())?
        .into_iter()
        .map(|v| v.as_i32())
        .collect()
}

const SOURCE: [i32; 4] = [3, 1, 2, 4];

/// The traces .NET 9 prints for `new List<int> { 3, 1, 2, 4 }` through the
/// same operators: an ordering computes its keys only when the elements it
/// orders are read, and a `Where` after it sees them in order.
#[test]
fn counting_runs_an_ordering_only_where_dotnet_does() {
    use EnumerableMethod as E;
    use Step::*;
    let (value, trace) = chain(&SOURCE, &[OrderBy, Take(2), Then(E::Count)]);
    assert_eq!((value, trace), (Some(Value::I32(2)), vec![]));

    let (value, trace) = chain(&SOURCE, &[OrderBy, Where, Then(E::Count)]);
    assert_eq!(value, Some(Value::I32(2)));
    assert_eq!(trace, [203, 201, 202, 204, 4, 3, 2, 1]);

    let (value, trace) = chain(&SOURCE, &[OrderBy, Take(2), Then(E::ToList)]);
    assert_eq!(items(value), Some(vec![4, 3]));
    assert_eq!(trace, [203, 201, 202, 204]);

    // Skipping past the end reads nothing, so computes no key.
    let (value, trace) = chain(&SOURCE, &[OrderBy, Skip(10), Then(E::ToList)]);
    assert_eq!(items(value), Some(vec![]));
    assert_eq!(trace, Vec::<i32>::new());
}

#[test]
fn reverse_reads_its_whole_source_first() {
    use EnumerableMethod as E;
    use Step::*;
    let (value, trace) = chain(&SOURCE, &[Where, Reverse, Then(E::ToList)]);
    assert_eq!(items(value), Some(vec![4, 2]));
    assert_eq!(trace, [3, 1, 2, 4]);

    let (value, trace) = chain(&SOURCE, &[Where, Reverse, Then(E::Count)]);
    assert_eq!((value, trace), (Some(Value::I32(2)), vec![3, 1, 2, 4]));

    // A `Where` after the reversal tests the elements backwards.
    let (value, trace) = chain(&SOURCE, &[Reverse, Where, Then(E::Count)]);
    assert_eq!((value, trace), (Some(Value::I32(2)), vec![4, 2, 1, 3]));

    // `Any()` with no `Where` reads only the length.
    let (value, trace) = chain(&SOURCE, &[Select, Reverse, Then(E::Any)]);
    assert_eq!((value, trace), (Some(Value::I32(1)), vec![]));

    let (value, _) = chain(&SOURCE, &[Skip(1), Take(2), Reverse, Then(E::ToList)]);
    assert_eq!(items(value), Some(vec![2, 1]));
}

#[test]
fn scalar_operators_over_queries() {
    use EnumerableMethod as E;
    use Step::*;
    let (value, trace) = chain(&SOURCE, &[Select, Then(E::LongCount)]);
    assert_eq!(
        (value, trace),
        (Some(Value::I64(4)), vec![103, 101, 102, 104])
    );

    // `Contains` stops at the first match; an ordering sorts first.
    let (value, trace) = chain(&SOURCE, &[Select, ThenWith(E::Contains, 20)]);
    assert_eq!((value, trace), (Some(Value::I32(1)), vec![103, 101, 102]));
    let (value, trace) = chain(&SOURCE, &[OrderBy, ThenWith(E::Contains, 2)]);
    assert_eq!(
        (value, trace),
        (Some(Value::I32(1)), vec![203, 201, 202, 204])
    );

    let (value, trace) = chain(&SOURCE, &[Select, Then(E::Min)]);
    assert_eq!(
        (value, trace),
        (Some(Value::I32(10)), vec![103, 101, 102, 104])
    );
    let (value, _) = chain(&SOURCE, &[Then(E::Max)]);
    assert_eq!(value, Some(Value::I32(4)));
    let (value, _) = chain(&SOURCE, &[ThenWith(E::ElementAt, 2)]);
    assert_eq!(value, Some(Value::I32(2)));
}

/// .NET calls a `Select`'s selector only for the last element (`Select.Last`
/// prints `[104]`) and tests a `Where` from the end, and its partitions can
/// skip a selector for the elements they drop: those bail rather than run
/// the lambdas in another order.
#[test]
fn operators_dotnet_optimizes_around_lambdas_bail() {
    use EnumerableMethod as E;
    use Step::*;
    for steps in [
        &[Select, Then(E::Last)][..],
        &[Where, Then(E::Last)],
        &[Where, ThenWith(E::ElementAt, 0)],
        &[Select, Skip(1), Then(E::ToList)],
        &[Where, Take(1), Then(E::ToList)],
    ] {
        assert_eq!(chain(&SOURCE, steps).0, None);
    }
}
