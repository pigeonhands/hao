//! Sorting: `List<T>.Sort` and `Array.Sort`, with the default comparer or a
//! `Comparison<T>`. A comparison runs the same calls in the same order as
//! .NET's introspective sort (`ArraySortHelper<T>`), so the result matches
//! even where it isn't unique (elements the comparison calls equal) and a
//! comparison with side effects sees the same calls.

use std::cmp::Ordering;

use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{ArrayMethod, SystemType};

use super::callback::{function, known, throw, Stop};
use super::exceptions;
use super::order;
use crate::intrinsics::{Intrinsic, IntrinsicCall};
use crate::value::Value;

/// .NET's limit below which a partition is insertion-sorted.
const INTROSORT_SIZE_THRESHOLD: usize = 16;

/// `Array.Sort<T>(T[])` or `Array.Sort<T>(T[], Comparison<T>)`.
pub(super) fn array(method: ArrayMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
    sort_array(method, call).unwrap_or_else(Intrinsic::from)
}

fn sort_array(method: ArrayMethod, call: &mut IntrinsicCall<'_>) -> Result<Intrinsic, Stop> {
    let args = call.pop_args();
    let (array, comparison) = match (method, args.as_slice()) {
        (ArrayMethod::Sort, [array]) => (array, None),
        (ArrayMethod::SortComparison, [array, comparison]) => (array, Some(comparison)),
        // An argument count neither overload has.
        _ => return Err(Stop::Unevaluable),
    };
    let array = match array {
        Value::Array(array) => array.clone(),
        Value::Null => {
            return Err(throw(exceptions::runtime(
                SystemType::ArgumentNullException,
            )))
        }
        _ => return Err(Stop::Unevaluable),
    };
    let before = array.borrow().items.clone();
    let mut items = before.clone();
    match comparison {
        None => sort_default(&mut items, call.method_type_arg(0).as_ref())?,
        Some(comparison) => {
            if *comparison == Value::Null {
                return Err(throw(exceptions::runtime(
                    SystemType::ArgumentNullException,
                )));
            }
            if items.len() > 1 {
                sort_with(&mut items, comparison, call)?;
            }
            // .NET sorts in place: a comparison that wrote to the array
            // would see its own writes moved.
            if array.borrow().items != before {
                return Err(Stop::Unevaluable);
            }
        }
    }
    crate::provenance::write(&array)
        .ok_or(Stop::Unevaluable)?
        .items = items;
    Ok(Intrinsic::Applied)
}

/// Sorts `items` by `Comparer<T>.Default` for `T` = `ty`. The default order
/// of the types it models is total, so any sort gives .NET's result.
pub(super) fn sort_default(items: &mut [Value], ty: Option<&TypeSig>) -> Result<(), Stop> {
    let mut failed = false;
    items.sort_by(|a, b| {
        order::compare(a, b, ty).unwrap_or_else(|| {
            failed = true;
            Ordering::Equal
        })
    });
    if failed {
        return Err(Stop::Unevaluable);
    }
    Ok(())
}

/// Sorts `items` by the `Comparison<T>` delegate `comparison`. An exception
/// it throws is caught and rethrown as `InvalidOperationException`, and a
/// comparison inconsistent enough to run off the array throws
/// `ArgumentException`, as .NET does.
pub(super) fn sort_with(
    items: &mut [Value],
    comparison: &Value,
    call: &mut IntrinsicCall<'_>,
) -> Result<(), Stop> {
    if *comparison == Value::Null {
        return Err(throw(exceptions::runtime(
            SystemType::ArgumentNullException,
        )));
    }
    let mut compare = |a: &Value, b: &Value| -> Result<i32, Fault> {
        let result = function(call, comparison, &[a.clone(), b.clone()]).map_err(Fault::Stop)?;
        known(result.as_i32()).map_err(Fault::Stop)
    };
    match introspective_sort(items, &mut compare) {
        Ok(()) => Ok(()),
        Err(Fault::Stop(Stop::Threw(thrown))) => {
            known(call.catch_thrown(thrown))?;
            Err(throw(exceptions::with_message(
                SystemType::InvalidOperationException,
                "Failed to compare two elements in the array.",
            )))
        }
        Err(Fault::Stop(stop)) => Err(stop),
        Err(Fault::OutOfRange) => Err(throw(exceptions::runtime(SystemType::ArgumentException))),
    }
}

/// Why a sort stopped.
enum Fault {
    Stop(Stop),
    /// The comparison moved an index past the array (.NET's
    /// `IndexOutOfRangeException`, reported as a bad comparer).
    OutOfRange,
}

type Compare<'a> = dyn FnMut(&Value, &Value) -> Result<i32, Fault> + 'a;

fn introspective_sort(keys: &mut [Value], compare: &mut Compare<'_>) -> Result<(), Fault> {
    if keys.len() > 1 {
        let depth_limit = 2 * (keys.len().ilog2() as usize + 1);
        intro_sort(keys, depth_limit, compare)?;
    }
    Ok(())
}

fn intro_sort(
    keys: &mut [Value],
    mut depth_limit: usize,
    compare: &mut Compare<'_>,
) -> Result<(), Fault> {
    let mut partition_size = keys.len();
    while partition_size > 1 {
        if partition_size <= INTROSORT_SIZE_THRESHOLD {
            if partition_size == 2 {
                return swap_if_greater(keys, compare, 0, 1);
            }
            if partition_size == 3 {
                swap_if_greater(keys, compare, 0, 1)?;
                swap_if_greater(keys, compare, 0, 2)?;
                return swap_if_greater(keys, compare, 1, 2);
            }
            return insertion_sort(&mut keys[..partition_size], compare);
        }
        if depth_limit == 0 {
            return heap_sort(&mut keys[..partition_size], compare);
        }
        depth_limit -= 1;
        let pivot = pick_pivot_and_partition(&mut keys[..partition_size], compare)?;
        intro_sort(&mut keys[pivot + 1..partition_size], depth_limit, compare)?;
        partition_size = pivot;
    }
    Ok(())
}

fn swap_if_greater(
    keys: &mut [Value],
    compare: &mut Compare<'_>,
    i: usize,
    j: usize,
) -> Result<(), Fault> {
    if compare(&keys[i], &keys[j])? > 0 {
        keys.swap(i, j);
    }
    Ok(())
}

fn pick_pivot_and_partition(keys: &mut [Value], compare: &mut Compare<'_>) -> Result<usize, Fault> {
    let hi = keys.len() - 1;
    let middle = hi >> 1;
    swap_if_greater(keys, compare, 0, middle)?;
    swap_if_greater(keys, compare, 0, hi)?;
    swap_if_greater(keys, compare, middle, hi)?;
    let pivot = keys[middle].clone();
    keys.swap(middle, hi - 1);
    let (mut left, mut right) = (0, hi - 1);
    while left < right {
        loop {
            left += 1;
            let item = keys.get(left).ok_or(Fault::OutOfRange)?;
            if compare(item, &pivot)? >= 0 {
                break;
            }
        }
        loop {
            right = right.checked_sub(1).ok_or(Fault::OutOfRange)?;
            if compare(&pivot, &keys[right])? >= 0 {
                break;
            }
        }
        if left >= right {
            break;
        }
        keys.swap(left, right);
    }
    if left != hi - 1 {
        keys.swap(left, hi - 1);
    }
    Ok(left)
}

fn heap_sort(keys: &mut [Value], compare: &mut Compare<'_>) -> Result<(), Fault> {
    let n = keys.len();
    for i in (1..=n >> 1).rev() {
        down_heap(keys, i, n, compare)?;
    }
    for i in (2..=n).rev() {
        keys.swap(0, i - 1);
        down_heap(keys, 1, i - 1, compare)?;
    }
    Ok(())
}

fn down_heap(
    keys: &mut [Value],
    mut i: usize,
    n: usize,
    compare: &mut Compare<'_>,
) -> Result<(), Fault> {
    let d = keys[i - 1].clone();
    while i <= n >> 1 {
        let mut child = 2 * i;
        if child < n && compare(&keys[child - 1], &keys[child])? < 0 {
            child += 1;
        }
        if compare(&d, &keys[child - 1])? >= 0 {
            break;
        }
        keys[i - 1] = keys[child - 1].clone();
        i = child;
    }
    keys[i - 1] = d;
    Ok(())
}

fn insertion_sort(keys: &mut [Value], compare: &mut Compare<'_>) -> Result<(), Fault> {
    for i in 0..keys.len() - 1 {
        let t = keys[i + 1].clone();
        let mut j = i as isize;
        while j >= 0 && compare(&t, &keys[j as usize])? < 0 {
            keys[j as usize + 1] = keys[j as usize].clone();
            j -= 1;
        }
        keys[(j + 1) as usize] = t;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sorts `values` by `key`, recording each comparison as .NET's
    /// `Comparison<int>` would see it.
    fn traced(values: &[i32], key: impl Fn(i32) -> i32) -> (Vec<i32>, Vec<(i32, i32)>) {
        let mut items: Vec<Value> = values.iter().map(|v| Value::I32(*v)).collect();
        let mut calls = Vec::new();
        let mut compare = |a: &Value, b: &Value| -> Result<i32, Fault> {
            let (a, b) = (a.as_i32().unwrap(), b.as_i32().unwrap());
            calls.push((a, b));
            Ok(key(a).cmp(&key(b)) as i32)
        };
        introspective_sort(&mut items, &mut compare).ok().unwrap();
        let sorted = items.iter().map(|v| v.as_i32().unwrap()).collect();
        (sorted, calls)
    }

    fn pairs(text: &str) -> Vec<(i32, i32)> {
        text.split(',')
            .map(|pair| {
                let (a, b) = pair.split_once(':').unwrap();
                (a.parse().unwrap(), b.parse().unwrap())
            })
            .collect()
    }

    /// `list.Sort((a, b) => (a / 10).CompareTo(b / 10))` on .NET 9: the
    /// partitioning path, with ties.
    #[test]
    fn matches_dotnet_comparison_by_comparison() {
        let data = [
            57, 12, 99, 31, 15, 70, 44, 18, 63, 27, 90, 11, 52, 38, 75, 19, 84, 46, 23, 68, 50, 13,
        ];
        let (sorted, calls) = traced(&data, |x| x / 10);
        assert_eq!(
            sorted,
            [
                13, 12, 15, 18, 19, 11, 23, 27, 31, 38, 46, 44, 57, 50, 52, 63, 68, 75, 70, 84, 99,
                90
            ]
        );
        let expected = "57:90,57:13,90:57,12:57,99:57,57:68,57:23,31:57,15:57,70:57,57:46,44:57,\
            18:57,63:57,57:84,57:19,27:57,50:57,57:75,57:38,11:57,52:57,57:52,75:50,63:75,63:50,\
            84:75,70:84,70:75,99:84,68:99,68:84,68:70,68:75,68:63,52:99,52:84,52:70,52:75,52:68,\
            52:63,52:50,90:99,12:13,23:12,31:23,15:31,15:23,15:12,46:31,44:46,18:44,18:46,18:31,\
            18:23,18:15,19:44,19:46,19:31,19:23,19:18,27:44,27:46,27:31,27:23,38:44,38:46,38:31,\
            11:44,11:46,11:38,11:31,11:27,11:23,11:19";
        assert_eq!(calls, pairs(&expected.replace([' ', '\n'], "")));
    }

    /// The insertion-sort path: `{ 5, 3, 8, 1, 9, 2 }` by value.
    #[test]
    fn matches_dotnet_on_a_small_list() {
        let (sorted, calls) = traced(&[5, 3, 8, 1, 9, 2], |x| x);
        assert_eq!(sorted, [1, 2, 3, 5, 8, 9]);
        assert_eq!(calls, pairs("3:5,8:5,1:8,1:5,1:3,9:8,2:9,2:8,2:5,2:3,2:1"));
    }

    /// A comparison that always answers "less" would run off the array;
    /// .NET reports it as a bad comparer.
    #[test]
    fn an_inconsistent_comparison_is_caught() {
        let mut items: Vec<Value> = (0..20).map(Value::I32).collect();
        let mut compare = |_: &Value, _: &Value| -> Result<i32, Fault> { Ok(-1) };
        assert!(matches!(
            introspective_sort(&mut items, &mut compare),
            Err(Fault::OutOfRange)
        ));
    }
}
