//! `System.Delegate`: `Combine` and `Remove` (what an event's `add` and
//! `remove` accessors call), equality, `GetInvocationList`, `Target` and
//! `Method`.
//!
//! A combined delegate holds the single delegates it was made of, so
//! `Remove` and `GetInvocationList` give back the same references .NET does.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{DelegateMethod, SystemType};

use crate::emul::Emulator;
use crate::interp::{delegate_of, invocation_list, Delegate};
use crate::intrinsics::{Intrinsic, Thrown};
use crate::value::{Native, Value};
use crate::RuntimeType;

use super::super::exceptions;
use super::super::reflection::MemberRef;

/// Whether two single delegates call the same method on the same target.
fn same_single(left: &Value, right: &Value) -> Option<bool> {
    let left = delegate_of(left)?;
    let right = delegate_of(right)?;
    let same_method = left.method == right.method || same_member(&left.method, &right.method);
    Some(same_method && left.target.same_reference(&right.target)?)
}

/// Two references to one method: the same entry, or a BCL method referenced
/// twice.
fn same_member(left: &MemberToken, right: &MemberToken) -> bool {
    matches!(
        (left, right),
        (
            MemberToken::MemberRef(_) | MemberToken::MethodSpec(_),
            MemberToken::MemberRef(_) | MemberToken::MethodSpec(_)
        )
    ) && left.display_name() == right.display_name()
}

/// Whether two invocation lists call the same methods on the same targets.
fn same_lists(left: &[Value], right: &[Value]) -> Option<bool> {
    if left.len() != right.len() {
        return Some(false);
    }
    for (l, r) in left.iter().zip(right) {
        if !same_single(l, r)? {
            return Some(false);
        }
    }
    Some(true)
}

/// `Delegate.Equals`: `null` and a non-delegate are unequal.
fn delegates_equal(left: &Value, right: &Value) -> Option<bool> {
    match (left, right) {
        (Value::Null, Value::Null) => Some(true),
        (Value::Null, _) | (_, Value::Null) => Some(false),
        (Value::Native(_), Value::Native(_)) => {
            same_lists(&invocation_list(left)?, &invocation_list(right)?)
        }
        (Value::Native(_), Value::Str(_) | Value::Array(_) | Value::Type(_) | Value::Object(_)) => {
            Some(false)
        }
        _ => None,
    }
}

/// A delegate calling `list`: `null` for none, the one delegate itself for
/// one, a combined delegate for more, as the first made it.
fn from_list(first: &Delegate, list: Vec<Value>) -> Value {
    match list.len() {
        0 => Value::Null,
        1 => list.into_iter().next().unwrap_or(Value::Null),
        _ => {
            let Some(last) = list.last().and_then(delegate_of) else {
                return Value::Unknown;
            };
            Value::Native(Native::new(Delegate {
                delegate_type: first.delegate_type.clone(),
                target: last.target,
                method: last.method,
                invocation_list: list,
            }))
        }
    }
}

/// Whether two delegates' types differ, as far as is known.
fn types_differ(left: &Delegate, right: &Delegate) -> bool {
    let of = |d: &Delegate| d.delegate_type.as_ref().and_then(RuntimeType::of_token);
    matches!((of(left), of(right)), (Some(l), Some(r)) if l != r)
}

/// `Combine(a, b)`: `null` gives the other back.
fn combine(left: Value, right: Value) -> Result<Value, SystemType> {
    match (&left, &right) {
        (Value::Null, _) => return Ok(right),
        (_, Value::Null) => return Ok(left),
        _ => {}
    }
    let (Some(first), Some(second)) = (delegate_of(&left), delegate_of(&right)) else {
        return Ok(Value::Unknown);
    };
    if types_differ(&first, &second) {
        return Err(SystemType::ArgumentException);
    }
    let (Some(mut list), Some(more)) = (invocation_list(&left), invocation_list(&right)) else {
        return Ok(Value::Unknown);
    };
    list.extend(more);
    Ok(from_list(&first, list))
}

/// `Remove(source, value)`: drops the last run of `value`'s delegates from
/// `source`'s; with no such run, `source` itself comes back.
fn remove(source: Value, value: Value) -> Option<Value> {
    if matches!(source, Value::Null) || matches!(value, Value::Null) {
        return Some(source);
    }
    let first = delegate_of(&source)?;
    let list = invocation_list(&source)?;
    let run = invocation_list(&value)?;
    if run.len() > list.len() {
        return Some(source);
    }
    for start in (0..=list.len() - run.len()).rev() {
        if same_lists(&list[start..start + run.len()], &run)? {
            let mut rest = list[..start].to_vec();
            rest.extend_from_slice(&list[start + run.len()..]);
            return Some(from_list(&first, rest));
        }
    }
    Some(source)
}

/// `RemoveAll(source, value)`: `Remove` until nothing changes.
fn remove_all(mut source: Value, value: Value) -> Option<Value> {
    loop {
        let removed = remove(source.clone(), value.clone())?;
        if removed.same_reference(&source) != Some(false) {
            return Some(removed);
        }
        source = removed;
    }
}

fn answer(value: Option<Value>) -> Intrinsic {
    Intrinsic::Value(value.unwrap_or(Value::Unknown))
}

/// A `Delegate` member.
pub(super) fn call(method: DelegateMethod, emu: &mut Emulator) -> Option<Intrinsic> {
    use DelegateMethod as D;
    Some(match method {
        D::Combine => {
            let right = emu.pop();
            let left = emu.pop();
            match combine(left, right) {
                Ok(value) => Intrinsic::Value(value),
                Err(exception) => Intrinsic::Threw(Thrown::new(exceptions::runtime(exception))),
            }
        }
        D::CombineMany => {
            let Value::Array(array) = emu.pop() else {
                return Some(Intrinsic::Value(Value::Unknown));
            };
            let items: Vec<Value> = array.borrow().iter().cloned().collect();
            let mut combined = Value::Null;
            for item in items {
                combined = match combine(combined, item) {
                    Ok(value) => value,
                    Err(exception) => {
                        return Some(Intrinsic::Threw(Thrown::new(exceptions::runtime(
                            exception,
                        ))))
                    }
                };
            }
            Intrinsic::Value(combined)
        }
        D::Remove => {
            let value = emu.pop();
            let source = emu.pop();
            answer(remove(source, value))
        }
        D::RemoveAll => {
            let value = emu.pop();
            let source = emu.pop();
            answer(remove_all(source, value))
        }
        D::op_Equality | D::op_Inequality | D::Equals => {
            let right = emu.pop();
            let left = emu.pop();
            let equal = delegates_equal(&left, &right);
            let equal = if method == D::op_Inequality {
                equal.map(|e| !e)
            } else {
                equal
            };
            answer(equal.map(|e| Value::I32(e.into())))
        }
        D::GetInvocationList => {
            let delegate = emu.pop();
            let element = TypeSig::Class(RuntimeType::of_system(SystemType::Delegate).token());
            answer(invocation_list(&delegate).map(|list| Value::array(Some(element), list)))
        }
        D::get_Target => {
            let delegate = emu.pop();
            answer(delegate_of(&delegate).map(|d| d.target))
        }
        D::get_Method => {
            let delegate = emu.pop();
            answer(
                delegate_of(&delegate)
                    .map(|d| Value::Native(Native::new(MemberRef { token: d.method }))),
            )
        }
    })
}
