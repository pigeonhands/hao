//! `Math`.

use super::*;

// ---------------------------------------------------------------- Math -------

/// `self` as `f64` if it is a known number.
pub(super) fn as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::F64(f, _) => Some(*f),
        Value::I32(n) => Some(*n as f64),
        Value::I64(n) => Some(*n as f64),
        _ => None,
    }
}

pub(super) fn math_apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        // Binary min/max over whatever numeric type the operands carry.
        Op::MathMax | Op::MathMin => {
            let b = emu.pop();
            let a = emu.pop();
            let want_max = op == Op::MathMax;
            let out = match (&a, &b) {
                (Value::F64(..), _) | (_, Value::F64(..)) => {
                    let (x, y) = (as_f64(&a)?, as_f64(&b)?);
                    let w = match (&a, &b) {
                        (Value::F64(_, wa), Value::F64(_, wb)) => wa.join(*wb),
                        (Value::F64(_, w), _) | (_, Value::F64(_, w)) => *w,
                        _ => FloatWidth::R8,
                    };
                    Value::F64(if want_max { x.max(y) } else { x.min(y) }, w)
                }
                (Value::I64(_), _) | (_, Value::I64(_)) => {
                    let (x, y) = (a.as_i64()?, b.as_i64()?);
                    Value::I64(if want_max { x.max(y) } else { x.min(y) })
                }
                _ => {
                    let (x, y) = (a.as_i32()?, b.as_i32()?);
                    Value::I32(if want_max { x.max(y) } else { x.min(y) })
                }
            };
            emu.push(out);
        }
        Op::MathAbs => {
            let out = match emu.pop() {
                Value::F64(f, w) => Value::F64(f.abs(), w),
                Value::I64(n) => Value::I64(n.wrapping_abs()),
                v => Value::I32(v.as_i32()?.wrapping_abs()),
            };
            emu.push(out);
        }
        Op::MathSign => {
            let v = emu.pop();
            let s = match &v {
                Value::F64(f, _) => f.partial_cmp(&0.0)? as i32, // -1/0/1 via Ordering
                _ => v.as_i64()?.signum() as i32,
            };
            // `Ordering as i32` is -1/0/1 (Less/Equal/Greater), matching Sign.
            emu.push(Value::I32(s));
        }
        // Unary double functions.
        Op::MathFloor | Op::MathCeiling | Op::MathRound | Op::MathTruncate | Op::MathSqrt => {
            let x = as_f64(&emu.pop())?;
            let r = match op {
                Op::MathFloor => x.floor(),
                Op::MathCeiling => x.ceil(),
                // .NET Math.Round is banker's rounding (round half to even).
                Op::MathRound => x.round_ties_even(),
                Op::MathTruncate => x.trunc(),
                Op::MathSqrt => x.sqrt(),
                _ => unreachable!(),
            };
            emu.push(Value::F64(r, FloatWidth::R8));
        }
        Op::MathPow => {
            let y = as_f64(&emu.pop())?;
            let x = as_f64(&emu.pop())?;
            emu.push(Value::F64(x.powf(y), FloatWidth::R8));
        }
        _ => unreachable!(),
    }
    Some(())
}
