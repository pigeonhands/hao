//! `System.Collections.Generic` intrinsics: `List<T>`, `Dictionary<K,V>`,
//! `HashSet<T>`, `Queue<T>` and `Stack<T>` as stateful native objects, plus
//! iteration through `IEnumerable<T>`/`IEnumerator<T>` over any of them or over a
//! known array.
//!
//! Element and key comparison follows the CLR's default equality (see
//! [`clr_equals`]); whenever that can't be decided — an unknown value, a struct,
//! a type that overrides `Equals` — the operation abandons the run rather than
//! guess.

mod dictionary;
mod list;
mod queue_stack;
mod set;

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::{
    DictionaryTMethod, HashSetTMethod, IDisposableMethod, IEnumerableTMethod, IEnumeratorTMethod,
    ListEnumeratorMethod, ListTMethod, QueueTMethod, StackTMethod,
};

use crate::emul::Emulator;
use crate::value::{ArrayEnumerator, Native, NativeObject, Value};

use super::pop_deref;

pub use dictionary::Dictionary;
pub use list::List;
pub use queue_stack::{Queue, Stack};
pub use set::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// `IEnumerable<T>.GetEnumerator()` over a known array or modeled collection.
    GetEnumerator,
    /// `IEnumerator<T>.MoveNext()` (also `List<T>.Enumerator.MoveNext`).
    MoveNext,
    /// `IEnumerator<T>.get_Current` (also `List<T>.Enumerator.Current`).
    GetCurrent,
    /// `Dispose()` on an enumerator or collection: nothing to release.
    Dispose,
    List(list::Op),
    Dictionary(dictionary::Op),
    HashSet(set::Op),
    Queue(queue_stack::QueueOp),
    Stack(queue_stack::StackOp),
}

/// A collection constructor the interpreter models.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ctor {
    List,
    Dictionary,
    HashSet,
    Queue,
    Stack,
}

pub(super) fn recognize_enumerable(m: IEnumerableTMethod) -> Option<Op> {
    match m {
        IEnumerableTMethod::GetEnumerator => Some(Op::GetEnumerator),
    }
}

pub(super) fn recognize_enumerator(m: IEnumeratorTMethod) -> Option<Op> {
    match m {
        IEnumeratorTMethod::MoveNext => Some(Op::MoveNext),
        IEnumeratorTMethod::GetCurrent => Some(Op::GetCurrent),
    }
}

pub(super) fn recognize_list_enumerator(m: ListEnumeratorMethod) -> Option<Op> {
    Some(match m {
        ListEnumeratorMethod::MoveNext => Op::MoveNext,
        ListEnumeratorMethod::GetCurrent => Op::GetCurrent,
        ListEnumeratorMethod::Dispose => Op::Dispose,
    })
}

pub(super) fn recognize_disposable(m: IDisposableMethod) -> Option<Op> {
    match m {
        IDisposableMethod::Dispose => Some(Op::Dispose),
    }
}

pub(super) fn recognize_list(m: ListTMethod) -> Option<Op> {
    list::recognize(m).map(Op::List)
}

pub(super) fn recognize_dictionary(m: DictionaryTMethod) -> Option<Op> {
    dictionary::recognize(m).map(Op::Dictionary)
}

pub(super) fn recognize_hashset(m: HashSetTMethod) -> Option<Op> {
    set::recognize(m).map(Op::HashSet)
}

pub(super) fn recognize_queue(m: QueueTMethod) -> Option<Op> {
    queue_stack::recognize_queue(m).map(Op::Queue)
}

pub(super) fn recognize_stack(m: StackTMethod) -> Option<Op> {
    queue_stack::recognize_stack(m).map(Op::Stack)
}

/// The modeled collection constructor `callee` calls, if its overload is one we
/// model (an overload taking a comparer, say, is left to the generic fallback).
pub(super) fn recognize_ctor(callee: &MemberToken) -> Option<Ctor> {
    use hao::prelude::well_known::WellKnownMethod as W;
    let token = Some(callee)?;
    Some(match token.well_known_method()? {
        W::ListT(ListTMethod::New | ListTMethod::NewCapacity | ListTMethod::NewFrom) => Ctor::List,
        W::DictionaryT(DictionaryTMethod::New | DictionaryTMethod::NewCapacity)
            if list::empty_or_capacity(callee) =>
        {
            Ctor::Dictionary
        }
        W::HashSetT(HashSetTMethod::New) if super::member_param_count(callee) == 0 => Ctor::HashSet,
        W::QueueT(QueueTMethod::New) if list::empty_or_capacity(callee) => Ctor::Queue,
        W::StackT(StackTMethod::New) if list::empty_or_capacity(callee) => Ctor::Stack,
        _ => return None,
    })
}

pub(super) fn construct(ctor: Ctor, callee: &MemberToken, emu: &mut Emulator) -> Option<()> {
    let object = match ctor {
        Ctor::List => return list::construct(callee, emu),
        Ctor::Dictionary => {
            list::pop_capacity(callee, emu)?;
            Native::new(Dictionary::default())
        }
        Ctor::HashSet => Native::new(HashSet::default()),
        Ctor::Queue => {
            list::pop_capacity(callee, emu)?;
            Native::new(Queue::default())
        }
        Ctor::Stack => {
            list::pop_capacity(callee, emu)?;
            Native::new(Stack::default())
        }
    };
    emu.push(Value::Native(object));
    Some(())
}

pub(super) fn apply(op: Op, emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    match op {
        Op::GetEnumerator => {
            let enumerator = match pop_deref(emu) {
                Value::Array(a) => Native::new(ArrayEnumerator::new(a)),
                Value::Native(n) => CollectionEnumerator::over(&n)?,
                _ => return None,
            };
            emu.push(Value::Native(enumerator));
        }
        Op::MoveNext => {
            let e = receiver(emu)?;
            let more = e
                .with_mut::<ArrayEnumerator, _>(|e| Some(e.move_next()))
                .or_else(|| e.with_mut::<CollectionEnumerator, _>(|e| e.move_next()))??;
            emu.push(Value::I32(more as i32));
        }
        Op::GetCurrent => {
            // An invalid position (before the first / past the last element)
            // throws in the CLR; abandon instead.
            let e = receiver(emu)?;
            let current = e
                .with::<ArrayEnumerator, _>(|e| e.current())
                .or_else(|| e.with::<CollectionEnumerator, _>(|e| e.current()))??;
            emu.push(current);
        }
        Op::Dispose => {
            let target = receiver(emu)?;
            let disposable = target.with(|_: &ArrayEnumerator| ()).is_some()
                || target.with(|_: &CollectionEnumerator| ()).is_some()
                || target.collection(|_| ()).is_some();
            if !disposable {
                return None;
            }
        }
        Op::List(op) => list::apply(op, emu, callee)?,
        Op::Dictionary(op) => dictionary::apply(op, emu, callee)?,
        Op::HashSet(op) => set::apply(op, emu)?,
        Op::Queue(op) => queue_stack::apply_queue(op, emu, callee)?,
        Op::Stack(op) => queue_stack::apply_stack(op, emu, callee)?,
    }
    Some(())
}

/// The native object behind a popped receiver (a value-type enumerator is
/// called through a pointer to its local, so that is followed first).
fn receiver(emu: &mut Emulator) -> Option<Native> {
    match pop_deref(emu) {
        Value::Native(n) => Some(n),
        _ => None,
    }
}

/// The elements of an enumerable argument: a known array or any modeled
/// collection, in enumeration order.
pub(super) fn items_of(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::Array(a) => Some(a.borrow().items.clone()),
        Value::Native(n) => n.collection(|c| c.items()),
        _ => None,
    }
}

/// An enumerator over a modeled collection. It walks a snapshot of the
/// elements, and checks the source's version on every step: a collection
/// modified mid-enumeration makes the CLR throw, so the run is abandoned then.
/// `List<T>.Enumerator` is a struct in the CLR; here it is one shared object,
/// which matches every use except copying a live enumerator by value.
#[derive(Debug)]
struct CollectionEnumerator {
    source: Native,
    version: u64,
    items: Vec<Value>,
    pos: Option<usize>,
}

impl CollectionEnumerator {
    fn over(source: &Native) -> Option<Native> {
        let (items, version) = source.collection(|c| (c.items(), c.version()))?;
        Some(Native::new(CollectionEnumerator {
            source: source.clone(),
            version,
            items,
            pos: None,
        }))
    }

    fn move_next(&mut self) -> Option<bool> {
        if self.source.collection(|c| c.version())? != self.version {
            return None;
        }
        let next = self.pos.map_or(0, |p| p + 1);
        self.pos = Some(next.min(self.items.len()));
        Some(next < self.items.len())
    }

    fn current(&self) -> Option<Value> {
        self.items.get(self.pos?).cloned()
    }
}

impl NativeObject for CollectionEnumerator {
    fn type_name(&self) -> &'static str {
        "Enumerator"
    }
}

/// `a.Equals(b)` under the CLR's default equality, as a collection compares
/// elements and keys: strings and numbers by value (`NaN` equals itself, as
/// `Double.Equals` has it), `null` only to `null`, and reference types by
/// identity. `None` when it can't be decided: an unknown value, numbers of
/// different widths, a struct (compared field by field), or an object whose
/// type overrides `Equals`.
pub(super) fn clr_equals(a: &Value, b: &Value) -> Option<bool> {
    use Value as V;
    Some(match (a, b) {
        (V::Unknown, _) | (_, V::Unknown) => return None,
        (V::Null, V::Null) => true,
        (V::Null, _) | (_, V::Null) => false,
        (V::Str(x), V::Str(y)) => x == y,
        (V::I32(x), V::I32(y)) => x == y,
        (V::I64(x), V::I64(y)) => x == y,
        (V::F64(x, _), V::F64(y, _)) => x == y || (x.is_nan() && y.is_nan()),
        (V::I32(_) | V::I64(_) | V::F64(..), V::I32(_) | V::I64(_) | V::F64(..)) => return None,
        (V::Str(_), V::I32(_) | V::I64(_) | V::F64(..))
        | (V::I32(_) | V::I64(_) | V::F64(..), V::Str(_)) => false,
        (V::Native(x), V::Native(y)) => x == y,
        (V::Array(x), V::Array(y)) => std::rc::Rc::ptr_eq(x, y),
        (V::Encoding(x), V::Encoding(y)) => x == y,
        (V::Object(x), V::Object(y)) => {
            if !identity_equality(&x.borrow().ty) {
                return None;
            }
            std::rc::Rc::ptr_eq(x, y)
        }
        // Objects of distinct kinds can't be the same instance; a reference
        // type's default equality is identity, so they are unequal — unless
        // either side is a struct or overrides `Equals`.
        (V::Object(o), V::Str(_) | V::Native(_) | V::Array(_))
        | (V::Str(_) | V::Native(_) | V::Array(_), V::Object(o)) => {
            if !identity_equality(&o.borrow().ty) {
                return None;
            }
            false
        }
        (V::Native(_) | V::Array(_), V::Str(_) | V::Native(_) | V::Array(_))
        | (V::Str(_), V::Native(_) | V::Array(_)) => false,
        _ => return None,
    })
}

/// Whether instances of an in-module type compare by identity: a reference type
/// that neither it nor an in-module base overrides `Equals(object)`.
fn identity_equality(ty: &hao::dotnet::entries::Entry<hao::dotnet::entries::TypeDef>) -> bool {
    use hao::dotnet::entries::TypeDefOrRef;
    use hao::dotnet::md::streams::tables_stream::MethodFlags;
    let mut current = Some(ty.clone());
    let mut first = true;
    while let Some(t) = current {
        let td = t.get();
        if first && td.is_value_type() {
            return false;
        }
        first = false;
        let overrides = td.methods.iter().any(|m| {
            let m = m.get();
            m.name == "Equals"
                && m.signature.params.len() == 1
                && m.flags.contains(MethodFlags::Virtual)
        });
        if overrides {
            return false;
        }
        current = match &td.extends {
            Some(TypeDefOrRef::TypeDef(base)) => Some(base.clone()),
            _ => None,
        };
    }
    true
}
