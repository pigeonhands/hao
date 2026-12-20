//! The `List<T>` members that take a delegate: `Sort(Comparison<T>)` (and
//! the default `Sort()`), `Find`, `FindIndex`, `FindAll`, `Exists`,
//! `TrueForAll`, `RemoveAll`, `ForEach` and `ConvertAll`. Each calls its
//! delegate on the elements in the order .NET's `List<T>` does. A delegate
//! that changes the list makes `ForEach` throw, as in .NET; the others stop
//! the run, since .NET's result then depends on its backing array.

use hao::prelude::well_known::{ListTMethod, SystemType};

use super::super::callback::{function, holds, known, throw, Stop};
use super::super::{exceptions, sort};
use super::List;
use crate::intrinsics::{Intrinsic, IntrinsicCall, Invoked};
use crate::value::{zero_default, Native, Value};

/// Whether `method` takes a delegate (or sorts), and so runs here.
pub(crate) fn takes_delegate(method: ListTMethod) -> bool {
    use ListTMethod as L;
    match method {
        L::Sort
        | L::SortComparison
        | L::Find
        | L::FindIndex
        | L::FindAll
        | L::Exists
        | L::TrueForAll
        | L::RemoveAll
        | L::ForEach
        | L::ConvertAll => true,
        L::New
        | L::NewCapacity
        | L::NewFrom
        | L::Add
        | L::AddRange
        | L::Insert
        | L::Remove
        | L::RemoveAt
        | L::GetItem
        | L::SetItem
        | L::GetCount
        | L::Contains
        | L::IndexOf
        | L::Clear
        | L::Reverse
        | L::ToArray
        | L::GetEnumerator => false,
    }
}

/// A `List<T>` member that takes a delegate.
pub(crate) fn call(method: ListTMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
    member(method, call).unwrap_or_else(Intrinsic::from)
}

/// The list's version: it changes with every change to the list.
fn version(list: &Native) -> Result<u64, Stop> {
    known(list.collection(|c| c.version()))
}

/// The element at `index`, read now; `None` past the end.
fn item(list: &Native, index: usize) -> Result<Option<Value>, Stop> {
    known(list.with(|l: &List| l.items.get(index).cloned()))
}

/// Stops the run when a delegate changed the list.
fn unchanged(list: &Native, before: u64) -> Result<(), Stop> {
    if version(list)? != before {
        return Err(Stop::Unevaluable);
    }
    Ok(())
}

fn member(method: ListTMethod, call: &mut IntrinsicCall<'_>) -> Result<Intrinsic, Stop> {
    use ListTMethod as L;
    let args = call.pop_args();
    let [receiver, rest @ ..] = args.as_slice() else {
        return Err(Stop::Unevaluable);
    };
    let list = known(receiver.clone().into_native())?;
    known(list.with(|_: &List| ()))?;
    let element = call.type_arg(0);
    let before = version(&list)?;
    if method == L::Sort {
        let mut items = known(list.with(|l: &List| l.items.clone()))?;
        sort::sort_default(&mut items, element.as_ref())?;
        list.with_mut(|l: &mut List| l.replace_items(items));
        return Ok(Intrinsic::Applied);
    }
    let [delegate] = rest else {
        return Err(Stop::Unevaluable);
    };
    if *delegate == Value::Null {
        return Err(throw(exceptions::runtime(
            SystemType::ArgumentNullException,
        )));
    }
    let value = match method {
        L::SortComparison => {
            let mut items = known(list.with(|l: &List| l.items.clone()))?;
            if items.len() > 1 {
                sort::sort_with(&mut items, delegate, call)?;
                unchanged(&list, before)?;
            }
            list.with_mut(|l: &mut List| l.replace_items(items));
            return Ok(Intrinsic::Applied);
        }
        L::Find | L::FindIndex | L::Exists => {
            let mut found = None;
            let mut index = 0;
            while let Some(element) = item(&list, index)? {
                let matched = holds(call, delegate, &element)?;
                unchanged(&list, before)?;
                if matched {
                    found = Some((index, element));
                    break;
                }
                index += 1;
            }
            match (method, found) {
                (L::Find, Some((_, element))) => element,
                (L::Find, None) => zero_default(&known(element)?),
                (L::FindIndex, found) => Value::I32(found.map_or(-1, |(i, _)| i as i32)),
                (_, found) => Value::I32(found.is_some() as i32),
            }
        }
        L::TrueForAll => {
            let mut all = true;
            let mut index = 0;
            while let Some(element) = item(&list, index)? {
                let matched = holds(call, delegate, &element)?;
                unchanged(&list, before)?;
                if !matched {
                    all = false;
                    break;
                }
                index += 1;
            }
            Value::I32(all as i32)
        }
        L::FindAll | L::ConvertAll => {
            let mut results = Vec::new();
            let mut index = 0;
            while let Some(element) = item(&list, index)? {
                if method == L::FindAll {
                    if holds(call, delegate, &element)? {
                        results.push(element);
                    }
                } else {
                    results.push(function(call, delegate, &[element])?);
                }
                unchanged(&list, before)?;
                index += 1;
            }
            Value::Native(Native::new(List::with_items(results)))
        }
        // Each element tested once, in order; the ones kept close up.
        L::RemoveAll => {
            let items = known(list.with(|l: &List| l.items.clone()))?;
            let mut kept = Vec::with_capacity(items.len());
            for element in &items {
                let matched = holds(call, delegate, element)?;
                unchanged(&list, before)?;
                if !matched {
                    kept.push(element.clone());
                }
            }
            let removed = items.len() - kept.len();
            if removed > 0 {
                list.with_mut(|l: &mut List| l.replace_items(kept));
            }
            Value::I32(removed as i32)
        }
        L::ForEach => {
            let mut index = 0;
            while let Some(element) = item(&list, index)? {
                match call.invoke_delegate(delegate, &[element]) {
                    Invoked::Value(_) | Invoked::Void => {}
                    Invoked::Threw(thrown) => return Err(Stop::Threw(thrown)),
                    Invoked::NoOverride | Invoked::Unevaluable => return Err(Stop::Unevaluable),
                }
                if version(&list)? != before {
                    return Err(throw(exceptions::with_message(
                        SystemType::InvalidOperationException,
                        "Collection was modified; enumeration operation may not execute.",
                    )));
                }
                index += 1;
            }
            return Ok(Intrinsic::Applied);
        }
        L::Sort
        | L::New
        | L::NewCapacity
        | L::NewFrom
        | L::Add
        | L::AddRange
        | L::Insert
        | L::Remove
        | L::RemoveAt
        | L::GetItem
        | L::SetItem
        | L::GetCount
        | L::Contains
        | L::IndexOf
        | L::Clear
        | L::Reverse
        | L::ToArray
        | L::GetEnumerator => return Err(Stop::Unevaluable),
    };
    Ok(Intrinsic::Value(value))
}
