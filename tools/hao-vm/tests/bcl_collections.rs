//! `List<T>`, `Dictionary<K,V>`, `HashSet<T>`, `Queue<T>` and `Stack<T>` run as
//! modeled native objects, called through their instantiated (`TypeSpec`)
//! references as compiled IL emits them.

use hao::dotnet::il::{Emitter, MemberToken, MethodBody, OpCode};
use hao::prelude::well_known::{
    DictionaryTMethod as D, HashSetTMethod as H, ListEnumeratorMethod as LE, ListTMethod as L,
    QueueTMethod as Q, StackTMethod as S, WellKnownMethod,
};
use hao::prelude::*;
use hao_vm::interp::eval;
use hao_vm::value::Value;

struct Imports(Module);

impl Imports {
    fn new() -> Self {
        Imports(Module::new("C", ModuleKind::Dll, TargetRuntime::NetCore(9)))
    }

    fn on(&mut self, m: impl Into<WellKnownMethod>, type_args: &[TypeSig]) -> MemberToken {
        self.0
            .import_well_known_method_generic(m, type_args, &[])
            .unwrap()
    }
}

const INT: TypeSig = TypeSig::INT32;

fn run(body: MethodBody) -> Option<Value> {
    eval(&body, &[])
}

#[test]
fn list_add_insert_remove_and_query() {
    // var l = new List<int> { 3, 1, 2 }; l.Insert(0, 9); l.Remove(1);
    // return l[1] * 100 + l.Count * 10 + l.IndexOf(2);   // 3*100 + 3*10 + 2
    let mut m = Imports::new();
    let (new, add, insert, remove) = (
        m.on(L::New, &[INT]),
        m.on(L::Add, &[INT]),
        m.on(L::Insert, &[INT]),
        m.on(L::Remove, &[INT]),
    );
    let (item, count, index_of) = (
        m.on(L::GetItem, &[INT]),
        m.on(L::GetCount, &[INT]),
        m.on(L::IndexOf, &[INT]),
    );
    let body = Emitter::build(|e| {
        let l = e.declare_local(TypeSig::OBJECT);
        e.newobj(new);
        e.stloc(l);
        for v in [3, 1, 2] {
            e.ldloc(l).ldc_i4(v).callvirt(add.clone());
        }
        e.ldloc(l).ldc_i4(0).ldc_i4(9).callvirt(insert);
        e.ldloc(l).ldc_i4(1).callvirt(remove).op(OpCode::Pop);
        e.ldloc(l)
            .ldc_i4(1)
            .callvirt(item)
            .ldc_i4(100)
            .op(OpCode::Mul);
        e.ldloc(l)
            .callvirt(count)
            .ldc_i4(10)
            .op(OpCode::Mul)
            .op(OpCode::Add);
        e.ldloc(l).ldc_i4(2).callvirt(index_of).op(OpCode::Add);
        e.ret();
    });
    assert_eq!(run(body), Some(Value::I32(332)));
}

#[test]
fn list_foreach_through_its_struct_enumerator() {
    // var e = list.GetEnumerator();          // a struct, in a local
    // while (e.MoveNext()) sum += e.Current; // calls through &e
    let mut m = Imports::new();
    let (new, add, get_enum) = (
        m.on(L::New, &[INT]),
        m.on(L::Add, &[INT]),
        m.on(L::GetEnumerator, &[INT]),
    );
    let (move_next, current) = (m.on(LE::MoveNext, &[INT]), m.on(LE::GetCurrent, &[INT]));
    let body = Emitter::build(|e| {
        let l = e.declare_local(TypeSig::OBJECT);
        let it = e.declare_local(TypeSig::OBJECT);
        let sum = e.declare_local(INT);
        let (top, check) = (e.label(), e.label());
        e.newobj(new).stloc(l);
        for v in [5, 6, 7] {
            e.ldloc(l).ldc_i4(v).callvirt(add.clone());
        }
        e.ldloc(l).callvirt(get_enum).stloc(it);
        e.ldc_i4(0).stloc(sum);
        e.branch(OpCode::Br, check);
        e.mark(top);
        e.ldloc(sum)
            .ldloca(it)
            .call(current)
            .op(OpCode::Add)
            .stloc(sum);
        e.mark(check);
        e.ldloca(it).call(move_next.clone());
        e.branch(OpCode::Brtrue, top);
        e.ldloc(sum).ret();
    });
    assert_eq!(run(body), Some(Value::I32(18)));
}

#[test]
fn modifying_a_list_while_enumerating_it_abandons_the_run() {
    // The CLR throws InvalidOperationException on the second MoveNext.
    let mut m = Imports::new();
    let (new, add, get_enum) = (
        m.on(L::New, &[INT]),
        m.on(L::Add, &[INT]),
        m.on(L::GetEnumerator, &[INT]),
    );
    let move_next = m.on(LE::MoveNext, &[INT]);
    let body = Emitter::build(|e| {
        let l = e.declare_local(TypeSig::OBJECT);
        let it = e.declare_local(TypeSig::OBJECT);
        e.newobj(new).stloc(l);
        e.ldloc(l).ldc_i4(1).callvirt(add.clone());
        e.ldloc(l).callvirt(get_enum).stloc(it);
        e.ldloca(it).call(move_next.clone()).op(OpCode::Pop);
        e.ldloc(l).ldc_i4(2).callvirt(add);
        e.ldloca(it).call(move_next);
        e.ret();
    });
    assert_eq!(run(body), None);
}

#[test]
fn list_from_a_stack_takes_its_enumeration_order() {
    // var s = new Stack<int>(); s.Push(1); s.Push(2); s.Push(3);
    // var l = new List<int>(s);           // [3, 2, 1]
    // l.AddRange(l.ToArray());             // [3, 2, 1, 3, 2, 1]
    // return l[0] * 10 + l[4];             // 32
    let mut m = Imports::new();
    let (s_new, push) = (m.on(S::New, &[INT]), m.on(S::Push, &[INT]));
    let (from, add_range, to_array, item) = (
        m.on(L::NewFrom, &[INT]),
        m.on(L::AddRange, &[INT]),
        m.on(L::ToArray, &[INT]),
        m.on(L::GetItem, &[INT]),
    );
    let body = Emitter::build(|e| {
        let s = e.declare_local(TypeSig::OBJECT);
        let l = e.declare_local(TypeSig::OBJECT);
        e.newobj(s_new).stloc(s);
        for v in [1, 2, 3] {
            e.ldloc(s).ldc_i4(v).callvirt(push.clone());
        }
        e.ldloc(s).newobj(from).stloc(l);
        e.ldloc(l).ldloc(l).callvirt(to_array).callvirt(add_range);
        e.ldloc(l)
            .ldc_i4(0)
            .callvirt(item.clone())
            .ldc_i4(10)
            .op(OpCode::Mul);
        e.ldloc(l).ldc_i4(4).callvirt(item).op(OpCode::Add);
        e.ret();
    });
    assert_eq!(run(body), Some(Value::I32(32)));
}

#[test]
fn dictionary_indexer_add_remove_and_count() {
    // var d = new Dictionary<string, int>();
    // d.Add("a", 1); d.Add("b", 2); d["a"] = 10; d.Remove("b"); d["c"] = 3;
    // return d["a"] + d["c"] + d.Count * 100 + (d.ContainsKey("b") ? 1000 : 0);
    let mut m = Imports::new();
    let kv = [TypeSig::STRING, INT];
    let (new, add, set, get) = (
        m.on(D::New, &kv),
        m.on(D::Add, &kv),
        m.on(D::SetItem, &kv),
        m.on(D::GetItem, &kv),
    );
    let (remove, count, contains) = (
        m.on(D::Remove, &kv),
        m.on(D::GetCount, &kv),
        m.on(D::ContainsKey, &kv),
    );
    let body = Emitter::build(|e| {
        let d = e.declare_local(TypeSig::OBJECT);
        e.newobj(new).stloc(d);
        e.ldloc(d).ldstr("a").ldc_i4(1).callvirt(add.clone());
        e.ldloc(d).ldstr("b").ldc_i4(2).callvirt(add);
        e.ldloc(d).ldstr("a").ldc_i4(10).callvirt(set.clone());
        e.ldloc(d).ldstr("b").callvirt(remove).op(OpCode::Pop);
        e.ldloc(d).ldstr("c").ldc_i4(3).callvirt(set);
        e.ldloc(d).ldstr("a").callvirt(get.clone());
        e.ldloc(d).ldstr("c").callvirt(get).op(OpCode::Add);
        e.ldloc(d)
            .callvirt(count)
            .ldc_i4(100)
            .op(OpCode::Mul)
            .op(OpCode::Add);
        e.ldloc(d)
            .ldstr("b")
            .callvirt(contains)
            .ldc_i4(1000)
            .op(OpCode::Mul);
        e.op(OpCode::Add).ret();
    });
    assert_eq!(run(body), Some(Value::I32(213)));
}

#[test]
fn try_get_value_writes_the_out_local() {
    // int v = 77; bool hit = d.TryGetValue("k", out v);   // hit: v = 5
    // int w = 77; bool miss = d.TryGetValue("x", out w);  // miss: w = 0
    // return v * 100 + w * 10 + hit + miss;               // 501
    let mut m = Imports::new();
    let kv = [TypeSig::STRING, INT];
    let (new, add, try_get) = (
        m.on(D::New, &kv),
        m.on(D::Add, &kv),
        m.on(D::TryGetValue, &kv),
    );
    let body = Emitter::build(|e| {
        let d = e.declare_local(TypeSig::OBJECT);
        let v = e.declare_local(INT);
        let w = e.declare_local(INT);
        e.newobj(new).stloc(d);
        e.ldloc(d).ldstr("k").ldc_i4(5).callvirt(add);
        e.ldc_i4(77).stloc(v).ldc_i4(77).stloc(w);
        e.ldloc(d).ldstr("k").ldloca(v).callvirt(try_get.clone());
        e.ldloc(d).ldstr("x").ldloca(w).callvirt(try_get);
        e.op(OpCode::Add);
        e.ldloc(v).ldc_i4(100).op(OpCode::Mul).op(OpCode::Add);
        e.ldloc(w).ldc_i4(10).op(OpCode::Mul).op(OpCode::Add);
        e.ret();
    });
    assert_eq!(run(body), Some(Value::I32(501)));
}

#[test]
fn dictionary_failures_abandon_the_run() {
    // A missing key and a duplicate Add both throw in the CLR.
    let kv = [TypeSig::STRING, INT];
    let missing = {
        let mut m = Imports::new();
        let (new, get) = (m.on(D::New, &kv), m.on(D::GetItem, &kv));
        Emitter::build(|e| {
            e.newobj(new).ldstr("nope").callvirt(get).ret();
        })
    };
    assert_eq!(run(missing), None);
    let duplicate = {
        let mut m = Imports::new();
        let (new, add) = (m.on(D::New, &kv), m.on(D::Add, &kv));
        Emitter::build(|e| {
            let d = e.declare_local(TypeSig::OBJECT);
            e.newobj(new).stloc(d);
            e.ldloc(d).ldstr("k").ldc_i4(1).callvirt(add.clone());
            e.ldloc(d).ldstr("k").ldc_i4(2).callvirt(add);
            e.ldc_i4(0).ret();
        })
    };
    assert_eq!(run(duplicate), None);
}

#[test]
fn queue_stack_and_set() {
    // q.Enqueue(1); q.Enqueue(2); s.Push(q.Dequeue()); s.Push(3);
    // set.Add(5); bool again = set.Add(5);
    // return s.Pop() * 100 + s.Peek() * 10 + q.Count + set.Count + again;  // 3*100+1*10+1+1+0
    let mut m = Imports::new();
    let (q_new, enqueue, dequeue, q_count) = (
        m.on(Q::New, &[INT]),
        m.on(Q::Enqueue, &[INT]),
        m.on(Q::Dequeue, &[INT]),
        m.on(Q::GetCount, &[INT]),
    );
    let (s_new, push, pop, peek) = (
        m.on(S::New, &[INT]),
        m.on(S::Push, &[INT]),
        m.on(S::Pop, &[INT]),
        m.on(S::Peek, &[INT]),
    );
    let (h_new, h_add, h_count) = (
        m.on(H::New, &[INT]),
        m.on(H::Add, &[INT]),
        m.on(H::GetCount, &[INT]),
    );
    let body = Emitter::build(|e| {
        let (q, s, h) = (
            e.declare_local(TypeSig::OBJECT),
            e.declare_local(TypeSig::OBJECT),
            e.declare_local(TypeSig::OBJECT),
        );
        e.newobj(q_new).stloc(q);
        e.newobj(s_new).stloc(s);
        e.newobj(h_new).stloc(h);
        e.ldloc(q).ldc_i4(1).callvirt(enqueue.clone());
        e.ldloc(q).ldc_i4(2).callvirt(enqueue);
        e.ldloc(s).ldloc(q).callvirt(dequeue).callvirt(push.clone());
        e.ldloc(s).ldc_i4(3).callvirt(push);
        e.ldloc(h).ldc_i4(5).callvirt(h_add.clone()).op(OpCode::Pop);
        e.ldloc(s).callvirt(pop).ldc_i4(100).op(OpCode::Mul);
        e.ldloc(s)
            .callvirt(peek)
            .ldc_i4(10)
            .op(OpCode::Mul)
            .op(OpCode::Add);
        e.ldloc(q).callvirt(q_count).op(OpCode::Add);
        e.ldloc(h).callvirt(h_count).op(OpCode::Add);
        e.ldloc(h).ldc_i4(5).callvirt(h_add).op(OpCode::Add);
        e.ret();
    });
    assert_eq!(run(body), Some(Value::I32(312)));
}

#[test]
fn a_returned_list_is_readable_from_rust() {
    let mut m = Imports::new();
    let (new, add) = (
        m.on(L::New, &[TypeSig::STRING]),
        m.on(L::Add, &[TypeSig::STRING]),
    );
    let body = Emitter::build(|e| {
        let l = e.declare_local(TypeSig::OBJECT);
        e.newobj(new).stloc(l);
        e.ldloc(l).ldstr("x").callvirt(add.clone());
        e.ldloc(l).ldstr("y").callvirt(add);
        e.ldloc(l).ret();
    });
    let Some(Value::Native(list)) = run(body) else {
        panic!("expected a modeled list");
    };
    let items = list.with(|l: &hao_vm::List| l.items.clone()).unwrap();
    assert_eq!(items, vec![Value::Str("x".into()), Value::Str("y".into())]);
}
