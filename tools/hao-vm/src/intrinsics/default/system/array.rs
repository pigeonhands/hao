//! `Array`: the static helpers over single-dimension arrays, and an array's own
//! `Length`/`Clone`. Anything the CLR would throw on (a null or out-of-range
//! argument) abandons the run.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::ArrayMethod;

use super::*;
use crate::intrinsics::default::collections::clr_equals;
use crate::intrinsics::default::{deref, method_type_arg, pop_deref, write_ref};
use crate::value::{zero_default, Array, ArrayData};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Length,
    Copy,
    Clear,
    Reverse,
    IndexOf,
    Resize,
    Empty,
    Fill,
    Clone,
}

pub(super) fn recognize(m: ArrayMethod) -> Op {
    use ArrayMethod as A;
    match m {
        A::GetLength => Op::Length,
        A::Copy | A::CopyRange => Op::Copy,
        A::Clear => Op::Clear,
        A::Reverse => Op::Reverse,
        A::IndexOf => Op::IndexOf,
        A::Resize => Op::Resize,
        A::Empty => Op::Empty,
        A::Fill => Op::Fill,
        A::Clone => Op::Clone,
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    let params = member_param_count(callee);
    match op {
        Op::Length => {
            let a = array(pop_deref(emu))?;
            let len = a.borrow().len();
            emu.push(Value::I32(len as i32));
        }
        // `Copy(src, dst, length)` or `Copy(src, srcIndex, dst, dstIndex, length)`.
        Op::Copy => {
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
            let slice = src
                .borrow()
                .get(src_at..src_at.checked_add(length)?)?
                .to_vec();
            dst.borrow_mut()
                .get_mut(dst_at..dst_at.checked_add(length)?)?
                .clone_from_slice(&slice);
        }
        Op::Clear => {
            if params != 3 {
                return None;
            }
            let length = index(emu.pop())?;
            let at = index(emu.pop())?;
            let a = array(emu.pop())?;
            let mut a = a.borrow_mut();
            let zero = a.elem.clone();
            for slot in a.get_mut(at..at.checked_add(length)?)? {
                *slot = zero.as_ref().map_or(Value::Unknown, zero_default);
            }
        }
        Op::Reverse => {
            let range = if params == 3 {
                let length = index(emu.pop())?;
                Some((index(emu.pop())?, length))
            } else {
                None
            };
            let a = array(emu.pop())?;
            let mut a = a.borrow_mut();
            let (at, length) = range.unwrap_or((0, a.len()));
            a.get_mut(at..at.checked_add(length)?)?.reverse();
        }
        Op::IndexOf => {
            if params != 2 {
                return None;
            }
            let value = emu.pop();
            let a = array(emu.pop())?;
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
        Op::Resize => {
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
            items.resize(size, zero);
            write_ref(emu, &target, Value::array(elem, items))?;
        }
        Op::Empty => emu.push(Value::array(method_type_arg(callee, 0), Vec::new())),
        Op::Fill => {
            if params != 2 {
                return None;
            }
            let value = emu.pop();
            let a = array(emu.pop())?;
            a.borrow_mut().fill(value);
        }
        Op::Clone => {
            let a = array(pop_deref(emu))?;
            if is_struct(&a.borrow()) {
                return None;
            }
            let copy = a.borrow().clone();
            emu.push(Value::Array(std::rc::Rc::new(std::cell::RefCell::new(
                copy,
            ))));
        }
    }
    Some(())
}

/// Whether `Array.Copy` moves elements between these arrays unchanged: the same
/// element type, or either side not a primitive (references copy as they are).
/// Structs are excluded: their elements are objects here, and copying one must
/// not leave both arrays sharing it.
fn copyable(src: &ArrayData, dst: &ArrayData) -> bool {
    if is_struct(src) || is_struct(dst) {
        return false;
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
