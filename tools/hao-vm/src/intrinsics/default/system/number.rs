//! Scalars read by the type they were declared with.
//!
//! On the stack a `bool`, `char`, `byte`, `int` and `uint` are all an `I32`,
//! and a `ulong` is an `I64` holding its bits. Math, conversion and bit
//! operations read their operands through the parameter types of the overload
//! being called.

use hao::dotnet::signature::{PrimitiveType, TypeSig};

use crate::emul::Emulator;
use crate::value::{FloatWidth, Value};

use super::integer::Kind;

/// A primitive type a parameter or result is declared with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Scalar {
    Bool,
    Char,
    Int(Kind),
    R4,
    R8,
}

/// A scalar's value.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Number {
    Int(i128),
    Float(f64),
}

impl Scalar {
    /// The scalar `ty` names; `None` for any other type (`nint`, `decimal`, a
    /// class).
    pub(super) fn of(ty: &TypeSig) -> Option<Scalar> {
        use PrimitiveType as P;
        let TypeSig::Primitive(primitive) = ty else {
            return None;
        };
        Some(match primitive {
            P::Boolean => Scalar::Bool,
            P::Char => Scalar::Char,
            P::I1 => Scalar::Int(Kind::I8),
            P::U1 => Scalar::Int(Kind::U8),
            P::I2 => Scalar::Int(Kind::I16),
            P::U2 => Scalar::Int(Kind::U16),
            P::I4 => Scalar::Int(Kind::I32),
            P::U4 => Scalar::Int(Kind::U32),
            P::I8 => Scalar::Int(Kind::I64),
            P::U8 => Scalar::Int(Kind::U64),
            P::R4 => Scalar::R4,
            P::R8 => Scalar::R8,
            _ => return None,
        })
    }

    /// `value` read as this type: a `bool` is 0 or 1, a `char` its code unit.
    pub(super) fn read(self, value: &Value) -> Option<Number> {
        Some(match self {
            Scalar::Bool => Number::Int((value.as_i64()? != 0).into()),
            Scalar::Char => Number::Int(Kind::U16.number(value.as_i64()?)),
            Scalar::Int(kind) => Number::Int(kind.number(value.as_i64()?)),
            Scalar::R4 | Scalar::R8 => match value {
                Value::F64(v, _) => Number::Float(*v),
                _ => return None,
            },
        })
    }

    /// The stack value of a float result of this type.
    pub(super) fn float(self, v: f64) -> Option<Value> {
        match self {
            Scalar::R4 => Some(Value::F64(v as f32 as f64, FloatWidth::R4)),
            Scalar::R8 => Some(Value::F64(v, FloatWidth::R8)),
            _ => None,
        }
    }
}

/// Pops `count` arguments, returned in declaration order.
pub(super) fn pop_args(emu: &mut Emulator, count: usize) -> Vec<Value> {
    let mut args: Vec<Value> = (0..count).map(|_| emu.pop()).collect();
    args.reverse();
    args
}
