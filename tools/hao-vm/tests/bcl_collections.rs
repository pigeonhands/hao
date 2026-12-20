//! `List<T>`, `Dictionary<K,V>`, `HashSet<T>`, `Queue<T>` and `Stack<T>` run as
//! modeled native objects, called through their instantiated (`TypeSpec`)
//! references as compiled IL emits them.

use hao::dotnet::il::MethodBody;
use hao::prelude::well_known::{
    DictionaryTMethod, HashSetTMethod, ListEnumeratorMethod, ListNestedType, ListTMethod,
    QueueTMethod, StackTMethod, SystemCollectionsGenericType,
};
use hao::prelude::*;
use hao_vm::interp::eval;
use hao_vm::value::Value;

fn module() -> Module {
    Module::new("C", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

fn run(body: MethodBody) -> Option<Value> {
    eval(&body, &[])
}

#[test]
fn list_add_insert_remove_and_query() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class List<i32> = SystemCollectionsGenericType::List_1 {
                ListTMethod::New, ListTMethod::Add, ListTMethod::Insert, ListTMethod::Remove,
                ListTMethod::GetItem, ListTMethod::GetCount, ListTMethod::IndexOf,
            }
        }
        result: i32,
        body {
            let l: List<i32> = new List<i32>();
            l.Add(const 3);
            l.Add(const 1);
            l.Add(const 2);
            l.Insert(const 0, const 9);             // {9, 3, 1, 2}
            _ = l.Remove(const 1);                  // {9, 3, 2}
            let second: i32 = l.GetItem(const 1);
            let count: i32 = l.GetCount();
            let at: i32 = l.IndexOf(const 2);
            let hundreds: i32 = second * 100;
            let tens: i32 = count * 10;
            let sum: i32 = hundreds + tens;
            let total: i32 = sum + at;
            return total;                            // 300 + 30 + 2
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(332)));
}

#[test]
fn new_picks_the_constructor_by_its_argument_count() {
    // Both constructors are imported unmarked: `new` finds them by the
    // catalog's call kind and takes the one with as many parameters as args.
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class List<i32> = SystemCollectionsGenericType::List_1 {
                ListTMethod::Add, ListTMethod::New, ListTMethod::NewCapacity,
                ListTMethod::GetCount,
            }
        }
        result: i32,
        body {
            let a: List<i32> = new List<i32>();           // List()
            let b: List<i32> = new List<i32>(const 8);    // List(int capacity)
            a.Add(const 1);
            b.Add(const 2);
            b.Add(const 3);
            let ac: i32 = a.GetCount();
            let bc: i32 = b.GetCount();
            let tens: i32 = ac * 10;
            let total: i32 = tens + bc;
            return total;                                 // 1 * 10 + 2
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(12)));
}

#[test]
fn new_without_a_matching_constructor_is_an_error() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class List<i32> = SystemCollectionsGenericType::List_1 {
                ListTMethod::New, ListTMethod::GetCount,
            }
        }
        result: i32,
        body {
            let l: List<i32> = new List<i32>(const 8);    // no List(int) imported
            let n: i32 = l.GetCount();
            return n;
        },
    };
    let err = body.unwrap_err().to_string();
    assert!(err.contains("no constructor taking 1 argument"), "{err}");
}

#[test]
fn list_foreach_through_its_struct_enumerator() {
    // The enumerator is a struct in a local, so MoveNext/Current are called
    // through its address.
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class List<i32> = SystemCollectionsGenericType::List_1 {
                ListTMethod::New, ListTMethod::Add, ListTMethod::GetEnumerator,
            }
            class Enumerator<i32> = ListNestedType::Enumerator {
                ListEnumeratorMethod::MoveNext, ListEnumeratorMethod::GetCurrent,
            }
        }
        result: i32,
        body {
            let l: List<i32> = new List<i32>();
            l.Add(const 5);
            l.Add(const 6);
            l.Add(const 7);
            let it: Enumerator<i32> = l.GetEnumerator();
            let sum: i32 = 0;
            while it.MoveNext() {
                let v: i32 = it.GetCurrent();
                sum += v;
            }
            return sum;
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(18)));
}

#[test]
fn modifying_a_list_while_enumerating_it_abandons_the_run() {
    // The CLR throws InvalidOperationException on the second MoveNext.
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class List<i32> = SystemCollectionsGenericType::List_1 {
                ListTMethod::New, ListTMethod::Add, ListTMethod::GetEnumerator,
            }
            class Enumerator<i32> = ListNestedType::Enumerator { ListEnumeratorMethod::MoveNext }
        }
        result: bool,
        body {
            let l: List<i32> = new List<i32>();
            l.Add(const 1);
            let it: Enumerator<i32> = l.GetEnumerator();
            _ = it.MoveNext();
            l.Add(const 2);
            return it.MoveNext();
        },
    }
    .unwrap();
    assert_eq!(run(body), None);
}

#[test]
fn list_from_a_stack_takes_its_enumeration_order() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class Stack<i32> = SystemCollectionsGenericType::Stack_1 {
                StackTMethod::New, StackTMethod::Push,
            }
            class List<i32> = SystemCollectionsGenericType::List_1 {
                ListTMethod::NewFrom, ListTMethod::AddRange, ListTMethod::ToArray,
                ListTMethod::GetItem,
            }
        }
        result: i32,
        body {
            let s: Stack<i32> = new Stack<i32>();
            s.Push(const 1);
            s.Push(const 2);
            s.Push(const 3);
            let l: List<i32> = new List<i32>(s);    // {3, 2, 1}
            let copy: [i32] = l.ToArray();
            l.AddRange(copy);                        // {3, 2, 1, 3, 2, 1}
            let first: i32 = l.GetItem(const 0);
            let fifth: i32 = l.GetItem(const 4);
            let tens: i32 = first * 10;
            let total: i32 = tens + fifth;
            return total;                            // 32
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(32)));
}

#[test]
fn dictionary_indexer_add_remove_and_count() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class Dict<string, i32> = SystemCollectionsGenericType::Dictionary_2 {
                DictionaryTMethod::New, DictionaryTMethod::Add, DictionaryTMethod::SetItem,
                DictionaryTMethod::GetItem, DictionaryTMethod::Remove, DictionaryTMethod::GetCount,
                DictionaryTMethod::ContainsKey,
            }
        }
        result: i32,
        body {
            let d: Dict<string, i32> = new Dict<string, i32>();
            d.Add(str "a", const 1);
            d.Add(str "b", const 2);
            d.SetItem(str "a", const 10);
            _ = d.Remove(str "b");
            d.SetItem(str "c", const 3);
            let a: i32 = d.GetItem(str "a");
            let c: i32 = d.GetItem(str "c");
            let count: i32 = d.GetCount();
            let has_b: i32 = d.ContainsKey(str "b");
            let hundreds: i32 = count * 100;
            let thousands: i32 = has_b * 1000;
            let sum: i32 = a + c;
            let sum: i32 = sum + hundreds;
            let total: i32 = sum + thousands;
            return total;                            // 10 + 3 + 200 + 0
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(213)));
}

#[test]
fn try_get_value_writes_the_out_local() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class Dict<string, i32> = SystemCollectionsGenericType::Dictionary_2 {
                DictionaryTMethod::New, DictionaryTMethod::Add, DictionaryTMethod::TryGetValue,
            }
        }
        result: i32,
        body {
            let d: Dict<string, i32> = new Dict<string, i32>();
            d.Add(str "k", const 5);
            let v: i32 = 77;
            let w: i32 = 77;
            let hit: i32 = d.TryGetValue(str "k", out v);   // v = 5
            let miss: i32 = d.TryGetValue(str "x", out w);  // w = default(int)
            let hundreds: i32 = v * 100;
            let tens: i32 = w * 10;
            let sum: i32 = hundreds + tens;
            let sum: i32 = sum + hit;
            let total: i32 = sum + miss;
            return total;                                    // 500 + 0 + 1 + 0
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(501)));
}

#[test]
fn dictionary_failures_abandon_the_run() {
    // A missing key and a duplicate Add both throw in the CLR.
    let mut module = module();
    let missing = hao::managed_body! {
        module: &mut module,
        import {
            class Dict<string, i32> = SystemCollectionsGenericType::Dictionary_2 {
                DictionaryTMethod::New, DictionaryTMethod::GetItem,
            }
        }
        result: i32,
        body {
            let d: Dict<string, i32> = new Dict<string, i32>();
            return d.GetItem(str "nope");
        },
    }
    .unwrap();
    assert_eq!(run(missing), None);

    let duplicate = hao::managed_body! {
        module: &mut module,
        import {
            class Dict<string, i32> = SystemCollectionsGenericType::Dictionary_2 {
                DictionaryTMethod::New, DictionaryTMethod::Add,
            }
        }
        result: i32,
        body {
            let d: Dict<string, i32> = new Dict<string, i32>();
            d.Add(str "k", const 1);
            d.Add(str "k", const 2);
            result = const 0;
        },
    }
    .unwrap();
    assert_eq!(run(duplicate), None);
}

#[test]
fn queue_stack_and_set() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class Queue<i32> = SystemCollectionsGenericType::Queue_1 {
                QueueTMethod::New, QueueTMethod::Enqueue, QueueTMethod::Dequeue,
                QueueTMethod::GetCount,
            }
            class Stack<i32> = SystemCollectionsGenericType::Stack_1 {
                StackTMethod::New, StackTMethod::Push, StackTMethod::Pop, StackTMethod::Peek,
            }
            class Set<i32> = SystemCollectionsGenericType::HashSet_1 {
                HashSetTMethod::New, HashSetTMethod::Add, HashSetTMethod::GetCount,
            }
        }
        result: i32,
        body {
            let q: Queue<i32> = new Queue<i32>();
            let s: Stack<i32> = new Stack<i32>();
            let h: Set<i32> = new Set<i32>();
            q.Enqueue(const 1);
            q.Enqueue(const 2);
            let front: i32 = q.Dequeue();
            s.Push(front);
            s.Push(const 3);
            _ = h.Add(const 5);
            let again: i32 = h.Add(const 5);         // already present
            let top: i32 = s.Pop();
            let next: i32 = s.Peek();
            let queued: i32 = q.GetCount();
            let distinct: i32 = h.GetCount();
            let hundreds: i32 = top * 100;
            let tens: i32 = next * 10;
            let sum: i32 = hundreds + tens;
            let sum: i32 = sum + queued;
            let sum: i32 = sum + distinct;
            let total: i32 = sum + again;
            return total;                            // 300 + 10 + 1 + 1 + 0
        },
    }
    .unwrap();
    assert_eq!(run(body), Some(Value::I32(312)));
}

#[test]
fn a_returned_list_is_readable_from_rust() {
    let mut module = module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            class List<string> = SystemCollectionsGenericType::List_1 {
                ListTMethod::New, ListTMethod::Add,
            }
        }
        result: object,
        body {
            let l: List<string> = new List<string>();
            l.Add(str "x");
            l.Add(str "y");
            result = l;
        },
    }
    .unwrap();
    let Some(Value::Native(list)) = run(body) else {
        panic!("expected a modeled list");
    };
    let items = list.with(|l: &hao_vm::List| l.items.clone()).unwrap();
    assert_eq!(items, vec![Value::Str("x".into()), Value::Str("y".into())]);
}

/// `foreach (var x in (IEnumerable<int>)list) sum += x;` as C# compiles it:
/// `IEnumerable<int>.GetEnumerator`, then the non-generic
/// `IEnumerator.MoveNext` with `IEnumerator<int>.Current`, then `Dispose`.
#[test]
fn foreach_over_an_enumerable_calls_the_non_generic_move_next() {
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::prelude::well_known::{
        IDisposableMethod, IEnumerableTMethod, IEnumeratorMethod, IEnumeratorTMethod,
    };
    let mut module = module();
    let int = [TypeSig::INT32];
    let mut generic = |method: WellKnownMethod| {
        module
            .import_well_known_method_generic(method, &int, &[])
            .unwrap()
    };
    let new = generic(ListTMethod::New.into());
    let add = generic(ListTMethod::Add.into());
    let get_enumerator = generic(IEnumerableTMethod::GetEnumerator.into());
    let current = generic(IEnumeratorTMethod::GetCurrent.into());
    let move_next = module
        .import_well_known_method(IEnumeratorMethod::MoveNext)
        .unwrap();
    let dispose = module
        .import_well_known_method(IDisposableMethod::Dispose)
        .unwrap();
    let body = Emitter::build(|e| {
        let enumerator = e.declare_local(TypeSig::OBJECT);
        let sum = e.declare_local(TypeSig::INT32);
        e.newobj(new);
        for v in [4, 5, 6] {
            e.dup().ldc_i4(v).callvirt(add.clone());
        }
        e.callvirt(get_enumerator).stloc(enumerator);
        e.ldc_i4(0).stloc(sum);
        let (top, done) = (e.label(), e.label());
        e.mark(top);
        e.ldloc(enumerator).callvirt(move_next);
        e.branch(OpCode::Brfalse, done);
        e.ldloc(sum).ldloc(enumerator).callvirt(current);
        e.op(OpCode::Add).stloc(sum);
        e.branch(OpCode::Br, top);
        e.mark(done);
        e.ldloc(enumerator).callvirt(dispose);
        e.ldloc(sum).ret();
    });
    assert_eq!(run(body), Some(Value::I32(15)));
}
