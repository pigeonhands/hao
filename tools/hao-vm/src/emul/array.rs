//! Array instructions: `newarr`, `ldlen`, element loads and stores, and `ldelema`.

use hao::dotnet::il::{Instruction, OpCode, Operand};

use super::escape::havoc_array;
use super::{operand_type_sig, Emulator, ELEMENT_BYTES, MAX_MODELED_ARRAY_LEN};
use crate::storage;
use crate::value::Value;

/// Whether `ty` is a struct of the module: a `newarr` of it leaves `I32(0)`
/// in each element until the element is first written or addressed.
fn is_in_module_struct(ty: &hao::dotnet::signature::TypeSig) -> bool {
    use hao::dotnet::entries::TypeDefOrRef;
    use hao::dotnet::signature::TypeSig;
    let definition = match ty {
        TypeSig::ValueType(TypeDefOrRef::TypeDef(definition)) => definition,
        TypeSig::GenericInst { generic, .. } => match &**generic {
            TypeSig::ValueType(TypeDefOrRef::TypeDef(definition)) => definition,
            _ => return false,
        },
        _ => return false,
    };
    let definition = definition.get();
    definition.is_value_type() && !definition.is_enum()
}

impl Emulator {
    /// `newarr`: a zero-filled array of the popped length, or `Unknown` past the
    /// length cap or the heap budget.
    pub(super) fn newarr(&mut self, insn: &Instruction) {
        let len = self.pop();
        let cap = self.max_array_len.unwrap_or(MAX_MODELED_ARRAY_LEN);
        let array = match len.as_i32() {
            // The length is constant-folded from attacker-controlled IL, so
            // an outsized `newarr` (e.g. `ldc.i4 0x7FFFFFFF`) would try to
            // allocate gigabytes and OOM while deobfuscating untrusted input.
            // Model an over-cap array as `Unknown` instead of allocating;
            // folding stops there rather than crashing the host.
            Some(n)
                if (0..=cap).contains(&n)
                    && self.allocate(n as usize * ELEMENT_BYTES).is_some() =>
            {
                let zero = match &insn.operand {
                    Operand::Token(t) => t
                        .as_type()
                        .map(|ty| crate::value::element_default(&ty))
                        .unwrap_or(Value::Unknown),
                    _ => Value::Unknown,
                };
                let elem = match &insn.operand {
                    Operand::Token(t) => t.as_type().and_then(|ty| crate::value::elem_sig(&ty)),
                    _ => None,
                };
                Value::array(elem, vec![zero; n as usize])
            }
            // A known length past the cap: record it so the concrete
            // interpreter can surface a limit error (the abstract path
            // ignores the flag and just degrades to `Unknown`).
            Some(n) if n > cap => {
                self.hit_array_cap = true;
                Value::Unknown
            }
            _ => Value::Unknown,
        };
        self.push(array);
    }

    /// `ldlen`: the length of a known array.
    pub(super) fn ldlen(&mut self) {
        let array = self.pop();
        self.push(match array {
            Value::Array(a) => Value::I32(a.borrow().len() as i32),
            _ => Value::Unknown,
        });
    }

    /// `ldelem.*`: read an array element.
    pub(super) fn load_element(&mut self, insn: &Instruction) {
        use OpCode as O;
        let index = self.pop().as_i32();
        let array = self.pop();
        let value = match (array, index) {
            (Value::Array(a), Some(i)) if i >= 0 => a
                .borrow()
                .get(i as usize)
                .cloned()
                .unwrap_or(Value::Unknown),
            _ => Value::Unknown,
        };
        let value = match operand_type_sig(insn) {
            Some(ty) if insn.opcode == O::Ldelem => match value {
                // A struct element nothing has written yet.
                Value::I32(0) if is_in_module_struct(&ty) => crate::value::zero_default(&ty),
                value => storage::stored_as(value, &ty),
            },
            _ => storage::loaded_by(insn.opcode, value),
        };
        self.push(value.value_copy());
    }

    /// `stelem.*`: write an array element.
    pub(super) fn store_element(&mut self, insn: &Instruction) {
        use OpCode as O;
        let value = self.pop().value_copy();
        let index = self.pop();
        let array = self.pop();
        let Value::Array(a) = array else {
            // Stored where the run can't follow it.
            self.escape(&value);
            return;
        };
        let Some(i) = index.as_i32() else {
            // Any element may be the one written, and the value is
            // now reachable through the array the run can't index.
            havoc_array(&a);
            self.escape(&value);
            return;
        };
        let token_type = operand_type_sig(insn).filter(|_| insn.opcode == O::Stelem);
        let Some(mut data) = crate::provenance::write(&a) else {
            return;
        };
        let location = token_type.as_ref().or(data.elem.as_ref()).cloned();
        if let Some(slot) = usize::try_from(i).ok().and_then(|i| data.get_mut(i)) {
            *slot = storage::store_to(insn.opcode, location.as_ref(), value);
        }
    }

    /// `ldelema`: push a managed pointer to the element.
    pub(super) fn element_address(&mut self) {
        let index = self.pop().as_i32();
        let array = self.pop();
        self.push(match (array, index) {
            (Value::Array(a), Some(i)) if i >= 0 && (i as usize) < a.borrow().len() => {
                Value::ElemRef(a, i as usize)
            }
            _ => Value::Unknown,
        });
    }
}
