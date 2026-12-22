//! Arrays that escape the abstract run: handed to a call, stored to a field,
//! or written where the run can't follow. Code the run doesn't see may then
//! read or change them, so the run forgets what they hold.

use std::rc::Rc;

use super::Emulator;
use crate::value::{Array, Value};

/// The array a value refers to or points into.
fn array_of(value: &Value) -> Option<&Array> {
    match value {
        Value::Array(a) | Value::ElemRef(a, _) | Value::BytePtr(a, _) => Some(a),
        _ => None,
    }
}

/// Makes every element of `array` unknown: any of them may have been written.
pub(super) fn havoc_array(array: &Array) {
    if let Some(mut array) = crate::provenance::write(array) {
        array
            .items
            .iter_mut()
            .for_each(|item| *item = Value::Unknown);
    }
}

/// Makes every element of `array`, and of each array reachable from it,
/// unknown, returning the arrays it reached.
fn havoc_reachable(array: Array) -> Vec<Array> {
    let mut seen: Vec<Array> = Vec::new();
    let mut work = vec![array];
    while let Some(array) = work.pop() {
        if seen.iter().any(|a| Rc::ptr_eq(a, &array)) {
            continue;
        }
        for item in array.borrow_mut().items.iter_mut() {
            if let Some(nested) = array_of(item) {
                work.push(nested.clone());
            }
            *item = Value::Unknown;
        }
        seen.push(array);
    }
    seen
}

impl Emulator {
    /// `value` has escaped the abstract run: an array it refers to (and every
    /// array reachable from that) holds unknown elements from now on, and the
    /// run's own references to them become unknown, so a later write through
    /// one isn't taken as the array's content. A concrete run follows its
    /// calls and fields itself, so nothing escapes it.
    pub(super) fn escape(&mut self, value: &Value) {
        if self.concrete {
            return;
        }
        let Some(array) = array_of(value) else {
            return;
        };
        let escaped = havoc_reachable(array.clone());
        let forget = |slot: &mut Value| {
            if array_of(slot).is_some_and(|a| escaped.iter().any(|e| Rc::ptr_eq(a, e))) {
                *slot = Value::Unknown;
            }
        };
        self.stack.iter_mut().for_each(forget);
        self.locals.iter_mut().for_each(forget);
        self.args.iter_mut().for_each(forget);
    }
}
