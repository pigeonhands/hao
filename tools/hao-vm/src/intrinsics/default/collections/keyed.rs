//! Looking up an element whose class overrides `Equals`, in a
//! `Dictionary`, a `HashSet` or a `List`. .NET's default comparer calls the
//! element's `GetHashCode` once per operation, then the stored element's
//! `Equals` for each stored element with the same hash; a `List` calls
//! each stored element's `Equals` in order. Those calls run here, ahead of
//! the operation, which then runs with its answer ([`Located`]).
//!
//! In a dictionary or set, stored elements with the same hash are tried
//! newest slot first, the order of .NET's bucket chains. That order is
//! visible only to an `Equals` with side effects.

use hao::prelude::well_known::{DictionaryTMethod, HashSetTMethod, ListTMethod, WellKnownMethod};

use super::super::callback::{known, Stop};
use super::super::overrides::{equals_with, hash_with, overrides_equals};
use super::super::{deref, member_param_count};
use super::{call_located, Dictionary, HashSet, List, Located};
use crate::intrinsics::{Intrinsic, IntrinsicCall};
use crate::value::{Native, Value};

/// Which argument of `method` is looked up, and whether the collection
/// hashes it. `None` for a method that compares no element.
fn probe_of(method: WellKnownMethod) -> Option<(usize, bool)> {
    use DictionaryTMethod as D;
    use HashSetTMethod as H;
    use ListTMethod as L;
    match method {
        WellKnownMethod::DictionaryT(
            D::Add | D::SetItem | D::GetItem | D::ContainsKey | D::TryGetValue | D::Remove,
        ) => Some((0, true)),
        WellKnownMethod::HashSetT(H::Add | H::Remove | H::Contains) => Some((0, true)),
        WellKnownMethod::ListT(L::Contains | L::IndexOf | L::Remove) => Some((0, false)),
        _ => None,
    }
}

/// `method` on a collection, when the element it looks up is an object
/// whose class overrides `Equals`; `None` (the call untouched) otherwise.
pub(crate) fn call(method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Option<Intrinsic> {
    let (probe_index, hashed) = probe_of(method)?;
    let params = member_param_count(call.token);
    let base = call.emu.stack.len().checked_sub(params)?.checked_sub(1)? + 1;
    let probe = deref(call.emu, call.emu.stack.get(base + probe_index)?.clone());
    if !overrides_equals(&probe) {
        return None;
    }
    let Value::Native(collection) = deref(call.emu, call.emu.stack[base - 1].clone()) else {
        return None;
    };
    let located = if hashed {
        locate_hashed(&collection, &probe, call)
    } else {
        locate_in_list(&collection, &probe, call)
    };
    match located {
        Ok(located) => {
            let answer = call_located(method, call.emu, call.token, Some(&located));
            Some(answer.unwrap_or(Intrinsic::Unevaluable))
        }
        Err(stop) => {
            call.emu.pop_many(params + 1);
            Some(stop.into())
        }
    }
}

/// The stored elements of a dictionary (its keys) or set, with each one's
/// slot and stored hash.
fn hashed_slots(collection: &Native) -> Result<Vec<(usize, Value, Option<i32>)>, Stop> {
    let slots = collection
        .with(|d: &Dictionary| d.keyed_slots())
        .or_else(|| collection.with(|s: &HashSet| s.keyed_slots()));
    known(slots)
}

fn locate_hashed(
    collection: &Native,
    probe: &Value,
    call: &mut IntrinsicCall<'_>,
) -> Result<Located, Stop> {
    let before = hashed_slots(collection)?;
    let located = find_hashed(&before, probe, call)?;
    // An `Equals` or `GetHashCode` that changed the collection.
    if hashed_slots(collection)? != before {
        return Err(Stop::Unevaluable);
    }
    Ok(located)
}

/// Where `probe` is among `slots`, asking its `GetHashCode` and the stored
/// elements' `Equals`.
fn find_hashed(
    slots: &[(usize, Value, Option<i32>)],
    probe: &Value,
    call: &mut IntrinsicCall<'_>,
) -> Result<Located, Stop> {
    let hash = hash_with(probe, call)?;
    for (slot, stored, stored_hash) in slots.iter().rev() {
        if !overrides_equals(stored) {
            // Its default `Equals` never matches `probe`; whether .NET calls
            // it can't be seen.
            continue;
        }
        match stored_hash {
            Some(stored_hash) if *stored_hash != hash => continue,
            Some(_) => {}
            // Added without its hash being asked: not by this model.
            None => return Err(Stop::Unevaluable),
        }
        if equals_with(stored, probe, call)? {
            return Ok(Located {
                slot: Some(*slot),
                hash: Some(hash),
            });
        }
    }
    Ok(Located {
        slot: None,
        hash: Some(hash),
    })
}

fn locate_in_list(
    collection: &Native,
    probe: &Value,
    call: &mut IntrinsicCall<'_>,
) -> Result<Located, Stop> {
    let before = known(collection.with(|l: &List| l.items.clone()))?;
    let mut slot = None;
    for (index, stored) in before.iter().enumerate() {
        if equals_with(stored, probe, call)? {
            slot = Some(index);
            break;
        }
    }
    if known(collection.with(|l: &List| l.items.clone()))? != before {
        return Err(Stop::Unevaluable);
    }
    Ok(Located { slot, hash: None })
}

/// Adds `key` to a dictionary being built, unless it is there already:
/// whether it was added. A key whose class overrides `Equals` is compared
/// through its overrides.
pub(crate) fn add_new_with(
    dictionary: &mut Dictionary,
    key: Value,
    value: Value,
    call: &mut IntrinsicCall<'_>,
) -> Result<bool, Stop> {
    if !overrides_equals(&key) {
        return known(dictionary.add_new(key, value));
    }
    let located = find_hashed(&dictionary.keyed_slots(), &key, call)?;
    if located.slot.is_some() {
        return Ok(false);
    }
    dictionary.insert_new(key, value, located.hash);
    Ok(true)
}
