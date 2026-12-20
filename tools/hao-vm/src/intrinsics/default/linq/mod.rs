//! `System.Linq.Enumerable`. `Where`, `Select` and `OrderBy` build a
//! deferred [`Query`](query::Query) that runs its delegates as it is
//! enumerated; `ToList`, `Count`, `First` and the other operators that
//! return a result run it then. A query is enumerated with `foreach` like any
//! sequence.

mod query;

use hao::prelude::well_known::{
    EnumerableMethod, IDisposableMethod, IEnumerableMethod, IEnumerableTMethod, IEnumeratorMethod,
    IEnumeratorTMethod, SystemType, WellKnownMethod,
};

use super::callback::{function, holds, known, throw, Stop};
use super::collections::{keyed, Dictionary, List};
use super::exceptions;
use crate::intrinsics::{Intrinsic, IntrinsicCall};
use crate::value::{zero_default, Native, Value};

use query::{SortKey, Stage};

/// A `System.Linq.Enumerable` operator.
pub(super) fn call(method: EnumerableMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
    operator(method, call).unwrap_or_else(Intrinsic::from)
}

fn operator(method: EnumerableMethod, call: &mut IntrinsicCall<'_>) -> Result<Intrinsic, Stop> {
    use EnumerableMethod as E;
    let args = call.pop_args();
    let source_type = call.method_type_arg(0);
    let key = |call: &IntrinsicCall<'_>, selector: &Value, descending| SortKey {
        selector: selector.clone(),
        descending,
        ty: call.method_type_arg(1),
    };
    let value = match (method, args.as_slice()) {
        (E::Where, [source, predicate]) => query::then(source, Stage::Where(predicate.clone()))?,
        (E::Select, [source, selector]) => query::then(source, Stage::Select(selector.clone()))?,
        (E::OrderBy, [source, selector]) => query::order_by(source, key(call, selector, false))?,
        (E::OrderByDescending, [source, selector]) => {
            query::order_by(source, key(call, selector, true))?
        }
        (E::ThenBy, [ordered, selector]) => query::then_by(ordered, key(call, selector, false))?,
        (E::ThenByDescending, [ordered, selector]) => {
            query::then_by(ordered, key(call, selector, true))?
        }
        (E::ToList, [source]) => {
            let items = query::run_of(source)?.drain(call)?;
            call.allocate(items.len() * crate::emul::ELEMENT_BYTES)
                .then_some(())
                .ok_or(Stop::Unevaluable)?;
            Value::Native(Native::new(List::with_items(items)))
        }
        (E::ToArray, [source]) => Value::array(source_type, query::run_of(source)?.drain(call)?),
        (E::ToDictionary, [source, selector]) => to_dictionary(source, selector, call)?,
        (E::Count, [source]) => count(query::count(source, call)?)?,
        (E::CountPredicate, [source, predicate]) => {
            let mut run = query::run_of(source)?;
            let mut matching = 0;
            while let Some(item) = run.next(call)? {
                matching += usize::from(holds(call, predicate, &item)?);
            }
            count(matching)?
        }
        (E::Any, [source]) => boolean(query::any(source, call)?),
        (E::AnyPredicate, [source, predicate]) => {
            boolean(first_where(source, Some(predicate), call)?.is_some())
        }
        (E::All, [source, predicate]) => {
            let mut run = query::run_of(source)?;
            let mut all = true;
            while let Some(item) = run.next(call)? {
                if !holds(call, predicate, &item)? {
                    all = false;
                    break;
                }
            }
            boolean(all)
        }
        (E::First, [source]) => match first_where(source, None, call)? {
            Some(item) => item,
            None => return Err(throw(no_elements("Sequence contains no elements"))),
        },
        (E::FirstPredicate, [source, predicate]) => {
            match first_where(source, Some(predicate), call)? {
                Some(item) => item,
                None => return Err(throw(no_elements("Sequence contains no matching element"))),
            }
        }
        (E::FirstOrDefault, [source]) => match first_where(source, None, call)? {
            Some(item) => item,
            None => zero_default(&known(source_type)?),
        },
        (E::FirstOrDefaultPredicate, [source, predicate]) => {
            match first_where(source, Some(predicate), call)? {
                Some(item) => item,
                None => zero_default(&known(source_type)?),
            }
        }
        (E::SumInt32, [source]) => sum(query::run_of(source)?.drain(call)?)?,
        (E::SumSelectorInt32, [source, selector]) => {
            let mut run = query::run_of(source)?;
            let mut values = Vec::new();
            while let Some(item) = run.next(call)? {
                values.push(function(call, selector, &[item])?);
            }
            sum(values)?
        }
        // An argument count no overload of the operator has.
        _ => return Err(Stop::Unevaluable),
    };
    Ok(Intrinsic::Value(value))
}

fn boolean(value: bool) -> Value {
    Value::I32(value as i32)
}

/// A count as `int`; past `int.MaxValue` .NET throws `OverflowException`.
fn count(count: usize) -> Result<Value, Stop> {
    match i32::try_from(count) {
        Ok(count) => Ok(Value::I32(count)),
        Err(_) => Err(throw(exceptions::runtime(SystemType::OverflowException))),
    }
}

/// `Sum` of `int`s, checked: an overflow throws `OverflowException`.
fn sum(values: Vec<Value>) -> Result<Value, Stop> {
    let mut total: i32 = 0;
    for value in values {
        match total.checked_add(known(value.as_i32())?) {
            Some(next) => total = next,
            None => return Err(throw(exceptions::runtime(SystemType::OverflowException))),
        }
    }
    Ok(Value::I32(total))
}

/// The `InvalidOperationException` `First` throws with no element to give.
fn no_elements(message: &str) -> Value {
    exceptions::with_message(SystemType::InvalidOperationException, message)
}

/// The first element of `source` (that `predicate` holds for), reading no
/// further.
fn first_where(
    source: &Value,
    predicate: Option<&Value>,
    call: &mut IntrinsicCall<'_>,
) -> Result<Option<Value>, Stop> {
    let mut run = query::run_of(source)?;
    while let Some(item) = run.next(call)? {
        match predicate {
            Some(predicate) if !holds(call, predicate, &item)? => continue,
            _ => return Ok(Some(item)),
        }
    }
    Ok(None)
}

/// `ToDictionary(keySelector)`: each element under its key. A repeated key
/// throws `ArgumentException`, a null one `ArgumentNullException`.
fn to_dictionary(
    source: &Value,
    selector: &Value,
    call: &mut IntrinsicCall<'_>,
) -> Result<Value, Stop> {
    let mut run = query::run_of(source)?;
    let mut dictionary = Dictionary::default();
    while let Some(item) = run.next(call)? {
        let key = function(call, selector, std::slice::from_ref(&item))?;
        if key == Value::Null {
            return Err(throw(exceptions::runtime(
                SystemType::ArgumentNullException,
            )));
        }
        if !keyed::add_new_with(&mut dictionary, key, item, call)? {
            return Err(throw(exceptions::runtime(SystemType::ArgumentException)));
        }
    }
    Ok(Value::Native(Native::new(dictionary)))
}

/// Enumerating a query: `GetEnumerator`, `MoveNext`, `Current` and
/// `Dispose` called on a query or its enumerator. `None` for a call on
/// anything else, which the collections model.
pub(super) fn enumeration(
    method: WellKnownMethod,
    call: &mut IntrinsicCall<'_>,
) -> Option<Intrinsic> {
    use WellKnownMethod as W;
    let receiver = super::deref(call.emu, call.emu.stack.last()?.clone());
    let answer = match method {
        W::IEnumerableT(IEnumerableTMethod::GetEnumerator)
        | W::IEnumerable(IEnumerableMethod::GetEnumerator) => {
            let enumerator = query::enumerator(&receiver)?;
            call.emu.pop();
            match enumerator {
                Ok(enumerator) => Intrinsic::Value(enumerator),
                Err(stop) => stop.into(),
            }
        }
        W::IEnumerator(IEnumeratorMethod::MoveNext) => {
            if !query::is_enumerator(&receiver) {
                return None;
            }
            call.emu.pop();
            match query::move_next(&receiver, call)? {
                Ok(more) => Intrinsic::Value(boolean(more)),
                Err(stop) => stop.into(),
            }
        }
        W::IEnumeratorT(IEnumeratorTMethod::GetCurrent)
        | W::IEnumerator(IEnumeratorMethod::GetCurrent) => {
            let current = query::current(&receiver)?;
            call.emu.pop();
            match current {
                Some(item) => Intrinsic::Value(item),
                // Before the first element or past the last: .NET's
                // iterators answer `default`, which this can't name.
                None => Intrinsic::Unevaluable,
            }
        }
        W::IDisposable(IDisposableMethod::Dispose) => {
            if !query::is_enumerator(&receiver) {
                return None;
            }
            call.emu.pop();
            Intrinsic::Applied
        }
        _ => return None,
    };
    Some(answer)
}
