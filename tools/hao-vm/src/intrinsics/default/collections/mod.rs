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
mod key_index;
pub(crate) mod keyed;
mod list;
pub(crate) mod list_callbacks;
mod queue_stack;
mod set;

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::{
    DictionaryTMethod, HashSetTMethod, IDisposableMethod, IEnumerableMethod, IEnumerableTMethod,
    IEnumeratorMethod, IEnumeratorTMethod, ListEnumeratorMethod, ListTMethod, QueueTMethod,
    StackTMethod, WellKnownMethod,
};

use crate::emul::Emulator;
use crate::intrinsics::Intrinsic;
use crate::value::{ArrayEnumerator, Native, NativeObject, Value};

use super::pop_deref;

pub use dictionary::Dictionary;
pub use list::List;
pub use queue_stack::{Queue, Stack};
pub use set::HashSet;

/// A collection or enumerator method: `List<T>`, `Dictionary<K,V>`,
/// `HashSet<T>`, `Queue<T>`, `Stack<T>`, and enumeration over them or an array.
/// Where an element compares equal in a collection, found ahead of the call
/// by asking an in-module class's own `Equals` and `GetHashCode` (see
/// [`keyed`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Located {
    /// The slot or index of the equal element, if there is one.
    pub(crate) slot: Option<usize>,
    /// The element's hash, kept with it when it is added.
    pub(crate) hash: Option<i32>,
}

pub(super) fn call(
    method: WellKnownMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<Intrinsic> {
    call_located(method, emu, callee, None)
}

/// [`call`], with the equal element already `located`.
pub(crate) fn call_located(
    method: WellKnownMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
    located: Option<&Located>,
) -> Option<Intrinsic> {
    use WellKnownMethod as W;
    match method {
        W::ListT(m) => return list::call(m, emu, callee, located),
        W::DictionaryT(m) => return dictionary::call(m, emu, callee, located),
        W::HashSetT(m) => return set::call(m, emu, located),
        W::QueueT(m) => return queue_stack::call_queue(m, emu, callee),
        W::StackT(m) => return queue_stack::call_stack(m, emu, callee),
        // `GetEnumerator()` over a known array or modeled collection.
        W::IEnumerableT(IEnumerableTMethod::GetEnumerator)
        | W::IEnumerable(IEnumerableMethod::GetEnumerator) => {
            let enumerator = match pop_deref(emu) {
                Value::Array(a) => Native::new(ArrayEnumerator::new(a)),
                Value::Native(n) => CollectionEnumerator::over(&n)?,
                _ => return None,
            };
            emu.push(Value::Native(enumerator));
        }
        // C# calls `MoveNext` through the non-generic `IEnumerator`, which
        // declares it.
        W::IEnumerator(IEnumeratorMethod::MoveNext)
        | W::ListEnumerator(ListEnumeratorMethod::MoveNext) => {
            let e = receiver(emu)?;
            let more = e
                .with_mut::<ArrayEnumerator, _>(|e| Some(e.move_next()))
                .or_else(|| e.with_mut::<CollectionEnumerator, _>(|e| e.move_next()))??;
            emu.push(Value::I32(more as i32));
        }
        W::IEnumeratorT(IEnumeratorTMethod::GetCurrent)
        | W::IEnumerator(IEnumeratorMethod::GetCurrent)
        | W::ListEnumerator(ListEnumeratorMethod::GetCurrent) => {
            // An invalid position (before the first / past the last element)
            // throws in the CLR; abandon instead.
            let e = receiver(emu)?;
            let current = e
                .with::<ArrayEnumerator, _>(|e| e.current())
                .or_else(|| e.with::<CollectionEnumerator, _>(|e| e.current()))??;
            emu.push(current);
        }
        // `Dispose()` on an enumerator or collection: nothing to release.
        W::IDisposable(IDisposableMethod::Dispose)
        | W::ListEnumerator(ListEnumeratorMethod::Dispose) => {
            let target = receiver(emu)?;
            let disposable = target.with(|_: &ArrayEnumerator| ()).is_some()
                || target.with(|_: &CollectionEnumerator| ()).is_some()
                || target.collection(|_| ()).is_some();
            if !disposable {
                return None;
            }
        }
        _ => return Some(Intrinsic::Unhandled),
    }
    Some(Intrinsic::Applied)
}

/// A collection constructor: pops its arguments and pushes the new collection.
/// An overload it doesn't model (one taking a comparer, say) is `Unhandled`.
pub(super) fn construct(
    method: WellKnownMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
) -> Option<Intrinsic> {
    use WellKnownMethod as W;
    let object = match method {
        W::ListT(ListTMethod::New | ListTMethod::NewCapacity | ListTMethod::NewFrom) => {
            list::construct(callee, emu)?;
            return Some(Intrinsic::Applied);
        }
        W::DictionaryT(DictionaryTMethod::New | DictionaryTMethod::NewCapacity)
            if list::empty_or_capacity(callee) =>
        {
            list::pop_capacity(callee, emu)?;
            Native::new(Dictionary::default())
        }
        W::HashSetT(HashSetTMethod::New) if super::member_param_count(callee) == 0 => {
            Native::new(HashSet::default())
        }
        W::QueueT(QueueTMethod::New | QueueTMethod::NewCapacity)
            if list::empty_or_capacity(callee) =>
        {
            list::pop_capacity(callee, emu)?;
            Native::new(Queue::default())
        }
        W::StackT(StackTMethod::New | StackTMethod::NewCapacity)
            if list::empty_or_capacity(callee) =>
        {
            list::pop_capacity(callee, emu)?;
            Native::new(Stack::default())
        }
        _ => return Some(Intrinsic::Unhandled),
    };
    Some(Intrinsic::Value(Value::Native(object)))
}

/// The native object behind a popped receiver (a value-type enumerator is
/// called through a pointer to its local, so that is followed first).
fn receiver(emu: &mut Emulator) -> Option<Native> {
    pop_deref(emu).into_native()
}

/// Pops a collection receiver (following a managed pointer) and runs `f` over
/// it as a `T`.
pub(super) fn with_receiver<T: NativeObject, R>(
    emu: &mut Emulator,
    f: impl FnOnce(&mut T) -> Option<R>,
) -> Option<R> {
    pop_deref(emu).with_native_mut(f)?
}

/// The elements of an enumerable argument: a known array or any modeled
/// collection, in enumeration order.
pub(super) fn items_of(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::Array(a) => Some(a.borrow().items.clone()),
        Value::Native(_) | Value::Object(_) => value.bcl_part()?.collection(|c| c.items()),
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
        // One object per type: equal types are the same reference.
        (V::Type(x), V::Type(y)) => x == y,
        (V::Type(_), V::Str(_) | V::Native(_) | V::Array(_))
        | (V::Str(_) | V::Native(_) | V::Array(_), V::Type(_)) => false,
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
pub(super) fn identity_equality(
    ty: &hao::dotnet::entries::Entry<hao::dotnet::entries::TypeDef>,
) -> bool {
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
        current = td
            .extends
            .as_ref()
            .and_then(TypeDefOrRef::resolve_definition);
    }
    true
}
