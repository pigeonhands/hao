//! Whether a closure can stand in for a method: its argument and result types
//! compared with how the runtime passes the method's.

use std::fmt;

use native::Type;

use super::managed_detour::passed::{HookedSignature, Passed};
use crate::call::{ClrKind, ClrValue};

/// Checks that a closure taking `args` and returning `returns` can stand in
/// for a method of `signature`; the error says what differs.
pub(super) fn check(
    signature: &HookedSignature,
    args: &[ClrValue],
    returns: ClrValue,
) -> Result<(), String> {
    if let Passed::Struct(shape) = &signature.returns {
        return Err(format!(
            "it returns struct {}, which a closure can't; use managed_detour",
            shape.name
        ));
    }
    if signature.args.len() != args.len() {
        return Err(format!(
            "it takes {} arguments (counting the instance), the callback takes {}",
            signature.args.len(),
            args.len()
        ));
    }
    for (index, (real, &declared)) in signature.args.iter().zip(args).enumerate() {
        if !accepts(real, declared) {
            return Err(format!(
                "argument {index} is {real}, the callback declares {declared}"
            ));
        }
    }
    if !accepts(&signature.returns, returns) {
        return Err(format!(
            "it returns {}, the callback returns {returns}",
            signature.returns
        ));
    }
    Ok(())
}

/// Whether a Rust value declared as `value` stands for one that is `passed`.
fn accepts(passed: &Passed, value: ClrValue) -> bool {
    let word = value.kind == ClrKind::Integer && value.size == size_of::<usize>();
    match passed {
        Passed::Nothing => value.kind == ClrKind::Void,
        Passed::Boolean => value.kind == ClrKind::Integer && value.size == 1,
        Passed::Primitive(primitive) => {
            let kind = if is_float(primitive) {
                ClrKind::Float
            } else {
                ClrKind::Integer
            };
            value.kind == kind && value.size == primitive.size()
        }
        Passed::Object => word || value.kind == ClrKind::Object,
        Passed::ByRef | Passed::Pointer | Passed::Struct(_) => word,
    }
}

fn is_float(primitive: &Type) -> bool {
    matches!(primitive, Type::F32 | Type::F64)
}

impl fmt::Display for Passed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nothing => f.write_str("void"),
            Self::Boolean => f.write_str("a 1-byte integer"),
            Self::Primitive(primitive) if is_float(primitive) => {
                write!(f, "a {}-byte float", primitive.size())
            }
            Self::Primitive(primitive) => write!(f, "a {}-byte integer", primitive.size()),
            Self::Object => f.write_str("an object"),
            Self::ByRef => f.write_str("a reference (pointer-sized)"),
            Self::Pointer => f.write_str("a pointer"),
            Self::Struct(shape) => write!(f, "struct {} (passed as a pointer)", shape.name),
        }
    }
}

#[cfg(test)]
mod tests {
    use native::Signature;

    use super::*;

    const fn value(kind: ClrKind, size: usize) -> ClrValue {
        ClrValue { kind, size }
    }
    const I32: ClrValue = value(ClrKind::Integer, 4);
    const BYTE: ClrValue = value(ClrKind::Integer, 1);
    const WORD: ClrValue = value(ClrKind::Integer, 8);
    const F32: ClrValue = value(ClrKind::Float, 4);
    const OBJECT: ClrValue = value(ClrKind::Object, 8);
    const VOID: ClrValue = value(ClrKind::Void, 0);

    fn method(args: Vec<Passed>, returns: Passed) -> HookedSignature {
        HookedSignature {
            args,
            has_this: false,
            returns,
            // Nothing here looks at it.
            native: Signature::builder().ret(Type::Void).build().unwrap(),
        }
    }

    #[test]
    fn an_object_can_be_a_reference_or_an_address() {
        let target = method(
            vec![Passed::Object, Passed::Primitive(Type::I32)],
            Passed::Nothing,
        );
        assert_eq!(check(&target, &[OBJECT, I32], VOID), Ok(()));
        assert_eq!(check(&target, &[WORD, I32], VOID), Ok(()));
        assert!(check(&target, &[I32], VOID).is_err());
    }

    #[test]
    fn a_mismatch_says_what_differs() {
        let target = method(vec![Passed::Primitive(Type::F32)], Passed::Object);
        let error = check(&target, &[I32], OBJECT).unwrap_err();
        assert!(error.contains("argument 0 is a 4-byte float"), "{error}");
        let error = check(&target, &[F32], VOID).unwrap_err();
        assert!(error.contains("returns an object"), "{error}");
        // An object can't stand for something that isn't one.
        let target = method(vec![Passed::Primitive(Type::I64)], Passed::Boolean);
        assert!(check(&target, &[OBJECT], BYTE).is_err());
        assert_eq!(check(&target, &[WORD], BYTE), Ok(()));
        assert!(check(&target, &[WORD], I32).is_err());
    }
}
