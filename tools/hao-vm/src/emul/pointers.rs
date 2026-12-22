//! Slot and pointer access: local/argument loads, stores and addresses, reads and
//! writes through managed pointers, and arithmetic on unmanaged byte pointers.

use hao::dotnet::il::{Instruction, OpCode, SlotAccess};

use super::{operand_type_sig, Emulator};
use crate::storage;
use crate::value::Value;

impl Emulator {
    /// The value a managed pointer refers to: an array element, an object's
    /// field, a local or an argument. `None` for anything else, including a
    /// static field's address, which lives in the interpreter's static store.
    pub fn load_through(&self, pointer: &Value) -> Option<Value> {
        Some(match pointer {
            Value::ElemRef(a, i) => a.borrow().get(*i).cloned().unwrap_or(Value::Unknown),
            Value::FieldRef(o, f) => o.borrow().load(f),
            Value::LocalRef(n) => self.local(*n),
            Value::ArgRef(n) => self.arg(*n),
            Value::BoxRef(b) => b.value.clone(),
            _ => return None,
        })
    }

    /// Stores `value` through a managed pointer, as [`load_through`](Self::load_through)
    /// reads it. `None` when `pointer` isn't one it resolves, so the caller can
    /// stop rather than drop the write; a box's value can't be replaced.
    pub fn store_through(&mut self, pointer: &Value, value: Value) -> Option<()> {
        match pointer {
            Value::ElemRef(a, i) => *crate::provenance::write(a)?.get_mut(*i)? = value,
            Value::FieldRef(o, f) => crate::provenance::write(o)?.store(f, value),
            Value::LocalRef(n) => self.set_local(*n, value),
            Value::ArgRef(n) => self.set_arg(*n, value),
            _ => return None,
        }
        Some(())
    }

    /// `ldind.*`: read through a managed pointer.
    pub(super) fn load_indirect(&mut self, insn: &Instruction) {
        use OpCode as O;
        let pointer = self.pop();
        let value = self.load_through(&pointer).unwrap_or(Value::Unknown);
        let value = match operand_type_sig(insn) {
            Some(ty) if insn.opcode == O::Ldobj => storage::stored_as(value, &ty),
            _ => storage::loaded_by(insn.opcode, value),
        };
        self.push(value.value_copy());
    }

    /// `stind.*`: write through a managed pointer.
    pub(super) fn store_indirect(&mut self, insn: &Instruction) {
        use OpCode as O;
        let value = self.pop().value_copy();
        let pointer = self.pop();
        let value = match operand_type_sig(insn) {
            Some(ty) if insn.opcode == O::Stobj => storage::stored_as(value, &ty),
            _ => {
                let location = match &pointer {
                    Value::ElemRef(a, _) => a.borrow().elem.clone(),
                    _ => None,
                };
                storage::store_to(insn.opcode, location.as_ref(), value)
            }
        };
        // An unresolved pointer's write is dropped here (the
        // interpreter stops before reaching this for one); what it
        // stored has gone where the run can't follow it.
        if self.store_through(&pointer, value.clone()).is_none() {
            self.escape(&value);
        }
    }

    /// `cpobj`: copy the value one pointer refers to into the other.
    pub(super) fn copy_object(&mut self) {
        let source = self.pop();
        let destination = self.pop();
        let value = self.load_through(&source).unwrap_or(Value::Unknown);
        let _ = self.store_through(&destination, value.value_copy());
    }

    /// A load, store or address-of on local `index`. A taken address lets the
    /// slot change behind the run's back, so the local becomes unknown.
    pub(super) fn access_local(&mut self, access: SlotAccess, index: usize) {
        match access {
            SlotAccess::Load => self.push(self.local(index).value_copy()),
            SlotAccess::Store => {
                let value = self.pop().value_copy();
                self.set_local(index, value);
            }
            SlotAccess::Address => {
                self.set_local(index, Value::Unknown);
                self.push(Value::Unknown);
            }
        }
    }

    /// A load, store or address-of on argument `index`, like
    /// [`access_local`](Self::access_local).
    pub(super) fn access_arg(&mut self, access: SlotAccess, index: usize) {
        match access {
            // A struct passed by value is copied; one passed by reference
            // (`this` of a struct's method, a `ref` parameter) is the
            // struct it points to.
            SlotAccess::Load => {
                let by_value = index < 64 && self.by_value_args & (1 << index) != 0;
                let value = self.arg(index);
                self.push(if by_value { value.value_copy() } else { value });
            }
            SlotAccess::Store => {
                let value = self.pop().value_copy();
                self.set_arg(index, value);
            }
            SlotAccess::Address => {
                self.set_arg(index, Value::Unknown);
                self.push(Value::Unknown);
            }
        }
    }

    /// Arithmetic on an unmanaged pointer into bytes: a pointer plus or minus
    /// an integer moves it, two pointers into one block subtract to their
    /// distance, and a conversion to a native or 64-bit integer keeps it a
    /// pointer (the address of a byte array's element becomes a `byte*`).
    /// `false` when `op` isn't one of these on a pointer.
    pub(super) fn pointer_arithmetic(&mut self, op: OpCode) -> bool {
        use OpCode as O;
        let integer = |v: &Value| match v {
            Value::I32(n) => Some(*n as i64),
            Value::I64(n) => Some(*n),
            _ => None,
        };
        match op {
            O::Conv_I | O::Conv_U | O::Conv_I8 | O::Conv_U8 => {
                let Some(top) = self.stack.last() else {
                    return false;
                };
                let Some((array, at)) = crate::raw::byte_pointer(top) else {
                    return false;
                };
                *self.stack.last_mut().unwrap() = Value::BytePtr(array, at);
                true
            }
            O::Add | O::Sub => {
                let [a, b] = match self.stack.as_slice() {
                    [.., a, b] => [a, b],
                    _ => return false,
                };
                let moved = match (a, b) {
                    (Value::BytePtr(..), n) if integer(n).is_some() => {
                        let delta = integer(n).unwrap();
                        let delta = if op == O::Sub {
                            delta.checked_neg()
                        } else {
                            Some(delta)
                        };
                        delta
                            .and_then(|delta| crate::raw::offset(a, delta))
                            .unwrap_or(Value::Unknown)
                    }
                    (n, Value::BytePtr(..)) if op == O::Add && integer(n).is_some() => {
                        crate::raw::offset(b, integer(n).unwrap()).unwrap_or(Value::Unknown)
                    }
                    (Value::BytePtr(x, i), Value::BytePtr(y, j)) if op == O::Sub => {
                        if std::rc::Rc::ptr_eq(x, y) {
                            match (i64::try_from(*i), i64::try_from(*j)) {
                                (Ok(i), Ok(j)) => Value::I64(i - j),
                                _ => Value::Unknown,
                            }
                        } else {
                            Value::Unknown
                        }
                    }
                    _ => return false,
                };
                self.stack.truncate(self.stack.len() - 2);
                self.push(moved);
                true
            }
            _ => false,
        }
    }
}
