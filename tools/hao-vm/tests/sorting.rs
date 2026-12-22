//! `List<T>` and `Array` members that take a delegate: `Sort` with a
//! `Comparison<T>` (and the default `Sort()`), `Find`, `RemoveAll`,
//! `ForEach` and the rest. Expected orders are .NET 9's.

use hao::dotnet::il::{Emitter, MemberToken, OpCode};
use hao::prelude::well_known::{ArrayMethod, ExceptionMethod, ListTMethod, SystemType};
use hao::prelude::*;
use hao_vm::{Run, StaticStore, Value, VmOptions};

struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
    /// `static int Log`, which lambdas and handlers append digits to.
    log: Entry<Field>,
}

fn fixture() -> Fixture {
    let mut module = Module::new("Sorting", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Sorting", "Holder").unwrap();
    let log = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Log",
        FieldSig { ty: TypeSig::INT32 },
    ));
    Fixture {
        module,
        holder,
        log,
    }
}

impl Fixture {
    fn list_member(&mut self, method: ListTMethod, element: TypeSig) -> MemberToken {
        self.module
            .import_well_known_method_generic(method, &[element], &[])
            .unwrap()
    }

    /// A delegate type with this `Invoke` signature, as its constructor.
    fn delegate_type(&mut self, name: &str, ret: TypeSig, params: Vec<TypeSig>) -> Entry<Method> {
        let ty = self
            .module
            .add_delegate("Sorting", name, MethodSig::new_instance(ret, params))
            .unwrap();
        let ctor = ty
            .get()
            .methods
            .iter()
            .find(|m| m.get().name == ".ctor")
            .unwrap()
            .clone();
        ctor
    }

    fn method(
        &self,
        name: &str,
        ret: TypeSig,
        params: Vec<TypeSig>,
        body: MethodBody,
    ) -> Entry<Method> {
        self.holder.add_method(
            Method::public_static(name, MethodSig::new_static(ret, params)).with_body(body),
        )
    }

    /// Pushes `new List<T> { values… }` from `push(e, value)`.
    fn list<V: Copy>(
        &mut self,
        e: &mut Emitter,
        element: TypeSig,
        values: &[V],
        push: impl Fn(&mut Emitter, V),
    ) {
        let new = self.list_member(ListTMethod::New, element.clone());
        let add = self.list_member(ListTMethod::Add, element);
        e.newobj(new);
        for v in values {
            e.dup();
            push(e, *v);
            e.callvirt(add.clone());
        }
    }

    fn run(&self, ret: TypeSig, body: MethodBody) -> Option<Value> {
        let entry = self.method("Entry", ret, vec![], body);
        Run::method(&entry)
            .statics(&mut StaticStore::new())
            .options(VmOptions::default())
            .value()
    }
}

fn delegate(e: &mut Emitter, ctor: &Entry<Method>, method: &Entry<Method>) {
    e.op(OpCode::Ldnull)
        .ldftn(method.clone())
        .newobj(ctor.clone());
}

fn items(value: Option<Value>) -> Vec<Value> {
    value
        .and_then(|v| v.with_native(|l: &hao_vm::List| l.items.clone()))
        .unwrap_or_else(|| panic!("expected a list"))
}

fn ints(values: &[i32]) -> Vec<Value> {
    values.iter().map(|v| Value::I32(*v)).collect()
}

/// `list.Sort((a, b) => a / 10 - b / 10)`: ties fall where .NET's
/// introspective sort leaves them.
#[test]
fn sort_with_a_comparison_matches_dotnet_with_ties() {
    let mut f = fixture();
    let data = [
        57, 12, 99, 31, 15, 70, 44, 18, 63, 27, 90, 11, 52, 38, 75, 19, 84, 46, 23, 68, 50, 13,
    ];
    let comparison = f.delegate_type("Comparison", TypeSig::INT32, vec![TypeSig::INT32; 2]);
    let by_tens = f.method(
        "ByTens",
        TypeSig::INT32,
        vec![TypeSig::INT32; 2],
        Emitter::build(|e| {
            e.ldarg(0).ldc_i4(10).op(OpCode::Div);
            e.ldarg(1).ldc_i4(10).op(OpCode::Div);
            e.op(OpCode::Sub).ret();
        }),
    );
    let sort = f.list_member(ListTMethod::SortComparison, TypeSig::INT32);
    let mut body = Emitter::new();
    f.list(&mut body, TypeSig::INT32, &data, |e, v| {
        e.ldc_i4(v);
    });
    body.dup();
    delegate(&mut body, &comparison, &by_tens);
    body.callvirt(sort).ret();
    let sorted = items(f.run(TypeSig::OBJECT, body.finish()));
    assert_eq!(
        sorted,
        ints(&[
            13, 12, 15, 18, 19, 11, 23, 27, 31, 38, 46, 44, 57, 50, 52, 63, 68, 75, 70, 84, 99, 90
        ])
    );
}

/// `list.Sort()` of strings: the current culture's order.
#[test]
fn sort_by_default_orders_text_as_the_culture_does() {
    let mut f = fixture();
    let words = [
        "b", "A", "a", "B", "10", "9", "ab", "Ab", "aB", "a1", "Z", "z",
    ];
    let sort = f.list_member(ListTMethod::Sort, TypeSig::STRING);
    let mut body = Emitter::new();
    f.list(&mut body, TypeSig::STRING, &words, |e, w| {
        e.ldstr(w);
    });
    body.dup().callvirt(sort).ret();
    let sorted = items(f.run(TypeSig::OBJECT, body.finish()));
    let expected = [
        "10", "9", "a", "A", "a1", "ab", "aB", "Ab", "b", "B", "z", "Z",
    ];
    assert_eq!(sorted, expected.map(|w| Value::Str(w.into())).to_vec());
}

/// `Find`, `FindIndex`, `Exists`, `TrueForAll`, `FindAll`, `RemoveAll` and
/// `ConvertAll` with `x => x % 2 == 0` and `x => x * 10`.
#[test]
fn predicate_members_answer_as_dotnet_does() {
    let run = |method: ListTMethod, values: &[i32]| {
        let mut f = fixture();
        let predicate = f.delegate_type("Predicate", TypeSig::BOOL, vec![TypeSig::INT32]);
        let converter = f.delegate_type("Converter", TypeSig::INT32, vec![TypeSig::INT32]);
        let even = f.method(
            "Even",
            TypeSig::BOOL,
            vec![TypeSig::INT32],
            Emitter::build(|e| {
                e.ldarg(0)
                    .ldc_i4(2)
                    .op(OpCode::Rem)
                    .ldc_i4(0)
                    .op(OpCode::Ceq)
                    .ret();
            }),
        );
        let tenfold = f.method(
            "Tenfold",
            TypeSig::INT32,
            vec![TypeSig::INT32],
            Emitter::build(|e| {
                e.ldarg(0).ldc_i4(10).op(OpCode::Mul).ret();
            }),
        );
        let member = if method == ListTMethod::ConvertAll {
            f.module
                .import_well_known_method_generic(method, &[TypeSig::INT32], &[TypeSig::INT32])
                .unwrap()
        } else {
            f.list_member(method, TypeSig::INT32)
        };
        let mut body = Emitter::new();
        let list = body.declare_local(TypeSig::OBJECT);
        f.list(&mut body, TypeSig::INT32, values, |e, v| {
            e.ldc_i4(v);
        });
        body.stloc(list).ldloc(list);
        if method == ListTMethod::ConvertAll {
            delegate(&mut body, &converter, &tenfold);
        } else {
            delegate(&mut body, &predicate, &even);
        }
        body.callvirt(member);
        if method == ListTMethod::RemoveAll {
            // The count removed is dropped; the list is the result.
            body.pop().ldloc(list);
        }
        body.ret();
        f.run(TypeSig::OBJECT, body.finish())
    };
    use ListTMethod as L;
    assert_eq!(run(L::Find, &[1, 3, 4, 6]), Some(Value::I32(4)));
    assert_eq!(run(L::Find, &[1, 3]), Some(Value::I32(0)));
    assert_eq!(run(L::FindIndex, &[1, 3, 4, 6]), Some(Value::I32(2)));
    assert_eq!(run(L::FindIndex, &[1]), Some(Value::I32(-1)));
    assert_eq!(run(L::Exists, &[1, 2]), Some(Value::I32(1)));
    assert_eq!(run(L::TrueForAll, &[2, 4, 5]), Some(Value::I32(0)));
    assert_eq!(items(run(L::FindAll, &[1, 2, 3, 4])), ints(&[2, 4]));
    assert_eq!(items(run(L::RemoveAll, &[1, 2, 3, 4])), ints(&[1, 3]));
    assert_eq!(items(run(L::ConvertAll, &[1, 2])), ints(&[10, 20]));
}

/// `list.ForEach(x => list.Add(x))` throws `InvalidOperationException`.
#[test]
fn for_each_that_changes_the_list_throws() {
    let mut f = fixture();
    let action = f.delegate_type("Action", TypeSig::VOID, vec![TypeSig::INT32]);
    let shared = f.holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Shared",
        FieldSig {
            ty: TypeSig::OBJECT,
        },
    ));
    let add = f.list_member(ListTMethod::Add, TypeSig::INT32);
    let for_each = f.list_member(ListTMethod::ForEach, TypeSig::INT32);
    let grow = {
        let shared = shared.clone();
        f.method(
            "Grow",
            TypeSig::VOID,
            vec![TypeSig::INT32],
            Emitter::build(move |e| {
                e.ldsfld(shared).ldarg(0).callvirt(add).ret();
            }),
        )
    };
    let invalid_operation = f
        .module
        .corlib_type(SystemType::InvalidOperationException)
        .unwrap();
    let message = f
        .module
        .import_well_known_method(ExceptionMethod::GetMessage)
        .unwrap();
    let mut body = Emitter::new();
    let result = body.declare_local(TypeSig::STRING);
    f.list(&mut body, TypeSig::INT32, &[1, 2], |e, v| {
        e.ldc_i4(v);
    });
    body.stsfld(shared.clone());
    body.try_catch(
        invalid_operation,
        |e| {
            e.ldsfld(shared.clone());
            delegate(e, &action, &grow);
            e.callvirt(for_each).ldstr("no throw").stloc(result);
        },
        |e| {
            e.callvirt(message).stloc(result);
        },
    );
    body.ldloc(result).ret();
    assert_eq!(
        f.run(TypeSig::STRING, body.finish()),
        Some(Value::Str(
            "Collection was modified; enumeration operation may not execute.".into()
        ))
    );
}

/// A comparison that throws: its `finally` runs, then `Sort` throws
/// `InvalidOperationException` for the caller's `catch`.
///
/// ```csharp
/// static int Boom(int a, int b) { try { throw new ArgumentException(); } finally { Log = Log * 10 + 1; } }
/// Log = 0;
/// try { new[] { 2, 1 }.Sort(Boom); } catch (InvalidOperationException e) { Log = Log * 10 + 2; return e.Message; }
/// ```
#[test]
fn an_exception_from_a_comparison_is_wrapped_after_its_finally() {
    let mut f = fixture();
    let comparison = f.delegate_type("Comparison", TypeSig::INT32, vec![TypeSig::INT32; 2]);
    let sort = f
        .module
        .import_well_known_method_generic(ArrayMethod::SortComparison, &[], &[TypeSig::INT32])
        .unwrap();
    let new_argument = f
        .module
        .import_well_known_method(hao::prelude::well_known::ArgumentExceptionMethod::New)
        .unwrap();
    let invalid_operation = f
        .module
        .corlib_type(SystemType::InvalidOperationException)
        .unwrap();
    let int = f.module.corlib_type(SystemType::Int32).unwrap();
    let message = f
        .module
        .import_well_known_method(ExceptionMethod::GetMessage)
        .unwrap();
    let log = f.log.clone();
    let append = move |e: &mut Emitter, digit: i32| {
        e.ldsfld(log.clone())
            .ldc_i4(10)
            .op(OpCode::Mul)
            .ldc_i4(digit)
            .op(OpCode::Add)
            .stsfld(log.clone());
    };
    let boom = {
        let append = append.clone();
        f.method(
            "Boom",
            TypeSig::INT32,
            vec![TypeSig::INT32; 2],
            Emitter::build(move |e| {
                let (start, handler, end) = (e.label(), e.label(), e.label());
                e.mark(start);
                e.newobj(new_argument).op(OpCode::Throw);
                e.mark(handler);
                append(e, 1);
                e.op(OpCode::Endfinally);
                e.mark(end);
                e.ldc_i4(0).ret();
                e.exception_handler(None, start, handler, handler, end);
            }),
        )
    };
    let mut body = Emitter::new();
    let result = body.declare_local(TypeSig::STRING);
    body.ldc_i4(0).stsfld(f.log.clone());
    body.try_catch(
        invalid_operation,
        |e| {
            e.ldc_i4(2).newarr(int);
            e.dup().ldc_i4(0).ldc_i4(2).op(OpCode::Stelem_I4);
            e.dup().ldc_i4(1).ldc_i4(1).op(OpCode::Stelem_I4);
            delegate(e, &comparison, &boom);
            e.call(sort).ldstr("no throw").stloc(result);
        },
        |e| {
            e.callvirt(message).stloc(result);
            append(e, 2);
        },
    );
    body.ldloc(result).ret();
    let entry = f.method("Entry", TypeSig::STRING, vec![], body.finish());
    let mut statics = StaticStore::new();
    let value = Run::method(&entry)
        .statics(&mut statics)
        .options(VmOptions::default())
        .value();
    assert_eq!(
        value,
        Some(Value::Str(
            "Failed to compare two elements in the array.".into()
        ))
    );
    assert_eq!(statics.get(&f.log), Value::I32(12));
}

/// `Array.Sort(int[], Comparison<int>)` sorts the array in place.
#[test]
fn array_sort_with_a_comparison() {
    let mut f = fixture();
    let comparison = f.delegate_type("Comparison", TypeSig::INT32, vec![TypeSig::INT32; 2]);
    let descending = f.method(
        "Descending",
        TypeSig::INT32,
        vec![TypeSig::INT32; 2],
        Emitter::build(|e| {
            e.ldarg(1).ldarg(0).op(OpCode::Sub).ret();
        }),
    );
    let sort = f
        .module
        .import_well_known_method_generic(ArrayMethod::SortComparison, &[], &[TypeSig::INT32])
        .unwrap();
    let int = f.module.corlib_type(SystemType::Int32).unwrap();
    let mut body = Emitter::new();
    let array = body.declare_local(TypeSig::OBJECT);
    body.ldc_i4(4).newarr(int).stloc(array);
    for (i, v) in [3, 9, 1, 5].into_iter().enumerate() {
        body.ldloc(array)
            .ldc_i4(i as i32)
            .ldc_i4(v)
            .op(OpCode::Stelem_I4);
    }
    body.ldloc(array);
    delegate(&mut body, &comparison, &descending);
    body.call(sort).ldloc(array).ret();
    let Some(Value::Array(sorted)) = f.run(TypeSig::OBJECT, body.finish()) else {
        panic!("expected an array");
    };
    assert_eq!(sorted.borrow().items, ints(&[9, 5, 3, 1]));
}
