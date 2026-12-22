//! `Array`: the static helpers over single-dimension arrays, and an array's own
//! `Length`/`Clone`. Anything the CLR would throw on (a null or out-of-range
//! argument) abandons the run.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::ArrayMethod;

use super::*;
use crate::intrinsics::default::collections::clr_equals;
use crate::intrinsics::default::{deref, method_type_arg, pop_deref, write_ref};
use crate::intrinsics::Intrinsic;
use crate::value::{zero_default, Array, ArrayData};

pub(super) fn call(m: ArrayMethod, emu: &mut Emulator, callee: &MemberToken) -> Option<Intrinsic> {
    use ArrayMethod as A;
    let params = member_param_count(callee);
    match m {
        // Sorting runs in `sort::array`, before this.
        A::Sort | A::SortComparison => return Some(Intrinsic::Unhandled),
        // An array of a runtime `Type` isn't modeled.
        A::CreateInstance => return Some(Intrinsic::Unhandled),
        A::GetLength => {
            let a = array(pop_deref(emu))?;
            let len = a.borrow().len();
            emu.push(Value::I32(len as i32));
        }
        // `Copy(src, dst, length)` or `Copy(src, srcIndex, dst, dstIndex, length)`.
        A::Copy | A::CopyRange => {
            let length = index(emu.pop())?;
            let (src, src_at, dst, dst_at) = if params == 5 {
                let dst_at = index(emu.pop())?;
                let dst = array(emu.pop())?;
                let src_at = index(emu.pop())?;
                (array(emu.pop())?, src_at, dst, dst_at)
            } else if params == 3 {
                let dst = array(emu.pop())?;
                (array(emu.pop())?, 0, dst, 0)
            } else {
                return None;
            };
            // A copy between primitive arrays of different types converts
            // (widens) each element; that isn't modeled.
            if !copyable(&src.borrow(), &dst.borrow()) {
                return None;
            }
            emu.charge_elements(length);
            // Each struct element is copied, not shared between the arrays.
            let slice: Vec<Value> = src
                .borrow()
                .get(src_at..src_at.checked_add(length)?)?
                .iter()
                .map(|item| item.clone().value_copy())
                .collect();
            crate::provenance::write(&dst)?
                .get_mut(dst_at..dst_at.checked_add(length)?)?
                .clone_from_slice(&slice);
        }
        A::Clear => {
            if params != 3 {
                return None;
            }
            let length = index(emu.pop())?;
            let at = index(emu.pop())?;
            let a = array(emu.pop())?;
            emu.charge_elements(length);
            let mut a = crate::provenance::write(&a)?;
            let zero = a.elem.clone();
            for slot in a.get_mut(at..at.checked_add(length)?)? {
                *slot = zero.as_ref().map_or(Value::Unknown, zero_default);
            }
        }
        A::Reverse | A::ReverseRange => {
            let range = if params == 3 {
                let length = index(emu.pop())?;
                Some((index(emu.pop())?, length))
            } else {
                None
            };
            let a = array(emu.pop())?;
            emu.charge_elements(a.borrow().len());
            let mut a = crate::provenance::write(&a)?;
            let (at, length) = range.unwrap_or((0, a.len()));
            a.get_mut(at..at.checked_add(length)?)?.reverse();
        }
        A::IndexOf | A::IndexOfObject => {
            if params != 2 {
                return None;
            }
            let value = emu.pop();
            let a = array(emu.pop())?;
            emu.charge_elements(a.borrow().len());
            let mut found = -1;
            for (i, item) in a.borrow().iter().enumerate() {
                if clr_equals(item, &value)? {
                    found = i as i32;
                    break;
                }
            }
            emu.push(Value::I32(found));
        }
        // `Resize(ref array, newSize)`: a new array of the new length holding the
        // old elements (a null array resizes from empty).
        A::Resize => {
            let size = index(emu.pop())?;
            let target = emu.pop();
            let (elem, mut items) = match deref(emu, target.clone()) {
                Value::Null => (method_type_arg(callee, 0), Vec::new()),
                Value::Array(a) => {
                    let a = a.borrow();
                    (a.elem.clone(), a.items.clone())
                }
                _ => return None,
            };
            let zero = elem.as_ref().map_or(Value::Unknown, zero_default);
            emu.allocate(size.checked_mul(crate::emul::ELEMENT_BYTES)?)?;
            items.resize(size, zero);
            write_ref(emu, &target, Value::array(elem, items))?;
        }
        A::Empty => emu.push(Value::array(method_type_arg(callee, 0), Vec::new())),
        A::Fill => {
            if params != 2 {
                return None;
            }
            let value = emu.pop();
            let a = array(emu.pop())?;
            emu.charge_elements(a.borrow().len());
            for slot in crate::provenance::write(&a)?.iter_mut() {
                *slot = value.clone().value_copy();
            }
        }
        A::Clone => {
            let a = array(pop_deref(emu))?;
            // An array of unknown element type isn't cloned.
            a.borrow().elem.as_ref()?;
            // A shallow copy: references are shared, structs copied.
            let mut copy = a.borrow().clone();
            for item in copy.iter_mut() {
                *item = std::mem::replace(item, Value::Unknown).value_copy();
            }
            emu.push(Value::Array(std::rc::Rc::new(std::cell::RefCell::new(
                copy,
            ))));
        }
    }
    Some(Intrinsic::Applied)
}

/// Whether `Array.Copy` moves elements between these arrays unchanged: the same
/// element type, or either side not a primitive (references copy as they are).
/// Struct arrays copy between arrays of the same struct (each element
/// copied, not shared).
fn copyable(src: &ArrayData, dst: &ArrayData) -> bool {
    if is_struct(src) || is_struct(dst) {
        return match (&src.elem, &dst.elem) {
            (Some(a), Some(b)) => hao::dotnet::signature::SigComparer::default().eq_type(a, b),
            _ => false,
        };
    }
    match (&src.elem, &dst.elem) {
        (Some(TypeSig::Primitive(a)), Some(TypeSig::Primitive(b))) => {
            a == b || (is_reference(a) && is_reference(b))
        }
        (Some(TypeSig::Primitive(p)), Some(_)) | (Some(_), Some(TypeSig::Primitive(p))) => {
            is_reference(p)
        }
        (Some(_), Some(_)) => true,
        _ => false,
    }
}

fn is_struct(a: &ArrayData) -> bool {
    matches!(a.elem, Some(TypeSig::ValueType(_)) | None)
}

fn is_reference(p: &hao::dotnet::signature::PrimitiveType) -> bool {
    use hao::dotnet::signature::PrimitiveType as P;
    matches!(p, P::String | P::Object)
}

fn array(value: Value) -> Option<Array> {
    match value {
        Value::Array(a) => Some(a),
        _ => None,
    }
}

/// A non-negative index or length argument.
fn index(value: Value) -> Option<usize> {
    usize::try_from(value.as_i32()?).ok()
}
