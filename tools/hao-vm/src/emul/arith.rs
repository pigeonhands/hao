//! The emulator's arithmetic: binary and bitwise operations, shifts,
//! comparisons and conversions over known values.
//!
//! An operation that can fail computes a `Result<_, Fault>`: the value it
//! produces ([`Value::Unknown`] when an operand isn't known), or the [`Fault`]
//! the CLR raises on these operands. The abstract emulator declines a fault
//! (pushes `Unknown`); the concrete interpreter throws the matching exception.
//!
//! Native integers are 64-bit, as in a 64-bit process: `conv.i`/`conv.u` make
//! an `I64`, and an `int32` operand combined with an `I64` is widened first
//! (sign-extended, or zero-extended for the unsigned `.un` operations), as
//! the JIT widens an `int32` combined with a `native int`.

use super::Emulator;
use crate::value::{FloatWidth, Value};

/// Why an operation on known operands produced no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// An integer division or remainder by zero: `DivideByZeroException`.
    DivideByZero,
    /// A checked operation overflowed, a checked conversion was out of range,
    /// or a signed `MIN / -1`: `OverflowException`.
    Overflow,
    /// ECMA-335 leaves the result unspecified, such as an unchecked conversion
    /// of NaN or an out-of-range float to an integer: no exception, but no
    /// value either.
    Unspecified,
}

/// How an `int32` operand widens when combined with a 64-bit one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Widen {
    /// Sign-extend (the signed operations).
    Signed,
    /// Zero-extend (the unsigned `.un` operations).
    Unsigned,
}

/// Two integer operands at one width, after widening a mixed pair.
enum IntPair {
    I32(i32, i32),
    I64(i64, i64),
}

fn widen(value: i32, how: Widen) -> i64 {
    match how {
        Widen::Signed => value as i64,
        Widen::Unsigned => value as u32 as i64,
    }
}

fn int_pair(a: &Value, b: &Value, how: Widen) -> Option<IntPair> {
    Some(match (a, b) {
        (Value::I32(x), Value::I32(y)) => IntPair::I32(*x, *y),
        (Value::I64(x), Value::I64(y)) => IntPair::I64(*x, *y),
        (Value::I32(x), Value::I64(y)) => IntPair::I64(widen(*x, how), *y),
        (Value::I64(x), Value::I32(y)) => IntPair::I64(*x, widen(*y, how)),
        _ => return None,
    })
}

/// `value` as its width holds it: an `r4` value is rounded to `float32`.
pub(crate) fn round_to_width(value: f64, width: FloatWidth) -> f64 {
    match width {
        FloatWidth::R4 => value as f32 as f64,
        FloatWidth::R8 => value,
    }
}

impl Emulator {
    /// Pops two operands and pushes the operation's result on them, or
    /// returns its fault (the operands consumed).
    pub(super) fn binary(
        &mut self,
        how: Widen,
        fi: impl Fn(i32, i32) -> Result<i32, Fault>,
        fl: impl Fn(i64, i64) -> Result<i64, Fault>,
        fd: impl Fn(f64, f64) -> Result<f64, Fault>,
    ) -> Result<(), Fault> {
        let b = self.pop();
        let a = self.pop();
        let r = match (&a, &b) {
            (Value::F64(x, wx), Value::F64(y, wy)) => {
                let width = wx.join(*wy);
                Value::F64(round_to_width(fd(*x, *y)?, width), width)
            }
            _ => match int_pair(&a, &b, how) {
                Some(IntPair::I32(x, y)) => Value::I32(fi(x, y)?),
                Some(IntPair::I64(x, y)) => Value::I64(fl(x, y)?),
                None => Value::Unknown,
            },
        };
        self.push(r);
        Ok(())
    }

    pub(super) fn bitwise(&mut self, fi: impl Fn(i32, i32) -> i32, fl: impl Fn(i64, i64) -> i64) {
        let b = self.pop();
        let a = self.pop();
        let r = match int_pair(&a, &b, Widen::Signed) {
            Some(IntPair::I32(x, y)) => Value::I32(fi(x, y)),
            Some(IntPair::I64(x, y)) => Value::I64(fl(x, y)),
            None => Value::Unknown,
        };
        self.push(r);
    }

    pub(super) fn shift(&mut self, right: bool, unsigned: bool) {
        let amount = self.pop().as_i32();
        let value = self.pop();
        let r = match (value, amount) {
            (Value::I32(x), Some(s)) => {
                let s = (s & 31) as u32;
                Value::I32(match (right, unsigned) {
                    (false, _) => x.wrapping_shl(s),
                    (true, false) => x.wrapping_shr(s),
                    (true, true) => ((x as u32) >> s) as i32,
                })
            }
            (Value::I64(x), Some(s)) => {
                let s = (s & 63) as u32;
                Value::I64(match (right, unsigned) {
                    (false, _) => x.wrapping_shl(s),
                    (true, false) => x.wrapping_shr(s),
                    (true, true) => ((x as u64) >> s) as i64,
                })
            }
            _ => Value::Unknown,
        };
        self.push(r);
    }

    pub(super) fn compare(&mut self, op: Cmp, unsigned: bool) {
        let b = self.pop();
        let a = self.pop();
        let how = if unsigned {
            Widen::Unsigned
        } else {
            Widen::Signed
        };
        let r = match (&a, &b) {
            // Float compares: the `.un` forms (`cgt.un`/`clt.un`) are *unordered*,
            // so a NaN operand makes them true; the ordered forms stay false on NaN
            // (Rust's `>`/`<` already give that). `ceq` has no unordered form.
            (Value::F64(x, _), Value::F64(y, _)) => {
                let unordered = unsigned && (x.is_nan() || y.is_nan());
                Some(match op {
                    Cmp::Eq => x == y,
                    Cmp::Gt => x > y || unordered,
                    Cmp::Lt => x < y || unordered,
                })
            }
            _ => match int_pair(&a, &b, how) {
                Some(IntPair::I32(x, y)) => Some(cmp_ints(x as i64, y as i64, op, unsigned, 32)),
                Some(IntPair::I64(x, y)) => Some(cmp_ints(x, y, op, unsigned, 64)),
                // References compare by identity. `cgt.un` against `null` is how
                // C# writes `x != null`.
                None => match op {
                    Cmp::Eq => a.same_reference(&b),
                    Cmp::Gt if unsigned && b == Value::Null => match &a {
                        Value::Null => Some(false),
                        a => a.is_reference().then_some(true),
                    },
                    _ => None,
                },
            },
        };
        self.push(match r {
            Some(b) => Value::I32(b as i32),
            None => Value::Unknown,
        });
    }

    /// An unchecked conversion (`conv.*`).
    pub(super) fn conv(&mut self, kind: Conv) -> Result<(), Fault> {
        let v = self.pop();
        let r = convert(&v, kind)?;
        self.push(r);
        Ok(())
    }

    /// Overflow-checked conversion (`conv.ovf.*`): the value when the source
    /// fits the target, [`Fault::Overflow`] when it doesn't (NaN and the
    /// infinities never fit). `src_unsigned` is the `.un` form, where an
    /// integer source's bits are read as unsigned; a float source is its value.
    pub(super) fn conv_ovf(&mut self, kind: Conv, src_unsigned: bool) -> Result<(), Fault> {
        let v = self.pop();
        let src: i128 = match (&v, src_unsigned) {
            (Value::I32(x), false) => *x as i128,
            (Value::I64(x), false) => *x as i128,
            (Value::I32(x), true) => *x as u32 as i128,
            (Value::I64(x), true) => *x as u64 as i128,
            (Value::F64(f, _), _) => {
                let t = f.trunc();
                // Beyond ±2^100 nothing fits any target; the bound also keeps
                // the `i128` conversion exact.
                if t.is_nan() || t.abs() >= 2f64.powi(100) {
                    return Err(Fault::Overflow);
                }
                t as i128
            }
            _ => {
                self.push(Value::Unknown);
                return Ok(());
            }
        };
        let Some((lo, hi)) = conv_range(kind) else {
            self.push(Value::Unknown);
            return Ok(());
        };
        if src < lo || src > hi {
            return Err(Fault::Overflow);
        }
        let r = match kind {
            Conv::I1 | Conv::U1 | Conv::I2 | Conv::U2 | Conv::I4 => Value::I32(src as i32),
            Conv::U4 => Value::I32(src as u32 as i32),
            Conv::I8 => Value::I64(src as i64),
            Conv::U8 => Value::I64(src as u64 as i64),
            Conv::R4 | Conv::R8 | Conv::RUn => {
                unreachable!("conv.ovf has no floating-point target")
            }
        };
        self.push(r);
        Ok(())
    }
}

/// `conv.*` of `v` to `kind` (see [`Emulator::conv`]).
fn convert(v: &Value, kind: Conv) -> Result<Value, Fault> {
    // A known float converting to an integer target truncates toward zero
    // (C# `(int)3.9 == 3`, `(int)-3.9 == -3`), then narrows exactly as the
    // integer-source path below (`as i8 as i32`, …). `conv.*` (non-`.ovf`)
    // leaves the result unspecified for a NaN/±inf source or a truncated
    // value outside the conversion's defined range (see
    // `conv_float_src_interval`).
    if let (Value::F64(f, _), Some((lo, hi))) = (v, conv_float_src_interval(kind)) {
        let t = f.trunc();
        // ±inf falls outside the half-open interval.
        if t.is_nan() || t < lo || t >= hi {
            return Err(Fault::Unspecified);
        }
        let s = t as i128;
        return Ok(match kind {
            Conv::I1 => Value::I32(s as i8 as i32),
            Conv::U1 => Value::I32(s as u8 as i32),
            Conv::I2 => Value::I32(s as i16 as i32),
            Conv::U2 => Value::I32(s as u16 as i32),
            Conv::I4 => Value::I32(s as i32),
            Conv::U4 => Value::I32(s as u32 as i32),
            Conv::I8 => Value::I64(s as i64),
            Conv::U8 => Value::I64(s as u64 as i64),
            Conv::R4 | Conv::R8 | Conv::RUn => {
                unreachable!("float target has no conv_float_src_interval")
            }
        });
    }
    let as_i64 = v.as_i64();
    Ok(match kind {
        Conv::I1 => as_i64.map(|i| Value::I32(i as i8 as i32)),
        Conv::U1 => as_i64.map(|i| Value::I32(i as u8 as i32)),
        Conv::I2 => as_i64.map(|i| Value::I32(i as i16 as i32)),
        Conv::U2 => as_i64.map(|i| Value::I32(i as u16 as i32)),
        Conv::I4 => as_i64.map(|i| Value::I32(i as i32)),
        Conv::U4 => as_i64.map(|i| Value::I32(i as u32 as i32)),
        Conv::I8 => as_i64.map(Value::I64),
        // `conv.u8` zero-extends a 32-bit source (treats it as unsigned), unlike
        // `conv.i8` which sign-extends; from int64 it is the identity.
        Conv::U8 => match v {
            Value::I32(x) => Some(Value::I64((*x as u32) as i64)),
            Value::I64(x) => Some(Value::I64(*x)),
            _ => None,
        },
        // To `float32`: rounded once, from the integer itself (not through a
        // `float64`, which would round twice).
        Conv::R4 => match v {
            Value::F64(f, _) => Some(Value::F64(*f as f32 as f64, FloatWidth::R4)),
            Value::I32(x) => Some(Value::F64(*x as f32 as f64, FloatWidth::R4)),
            Value::I64(x) => Some(Value::F64(*x as f32 as f64, FloatWidth::R4)),
            _ => None,
        },
        Conv::R8 => match v {
            Value::F64(f, _) => Some(Value::F64(*f, FloatWidth::R8)),
            _ => as_i64.map(|i| Value::F64(i as f64, FloatWidth::R8)),
        },
        // `conv.r.un` reads the integer source as *unsigned* before widening to
        // f64: `conv.r.un` of int32 `-1` is `4294967295.0`, not `-1.0` (the
        // signed `as_i64` path). A float source keeps its value and width.
        Conv::RUn => match v {
            Value::F64(f, w) => Some(Value::F64(*f, *w)),
            Value::I32(x) => Some(Value::F64(*x as u32 as f64, FloatWidth::R8)),
            Value::I64(x) => Some(Value::F64(*x as u64 as f64, FloatWidth::R8)),
            _ => None,
        },
    }
    .unwrap_or(Value::Unknown))
}

#[derive(Clone, Copy)]
pub(super) enum Cmp {
    Eq,
    Gt,
    Lt,
}

/// A conversion's target. The native integers convert as the 64-bit ones:
/// `conv.i` as [`I8`](Conv::I8), `conv.u` as [`U8`](Conv::U8).
#[derive(Clone, Copy)]
pub(super) enum Conv {
    I1,
    U1,
    I2,
    U2,
    I4,
    U4,
    I8,
    U8,
    R4,
    R8,
    RUn,
}

/// The inclusive target range of an integer conversion, for `conv.ovf` range
/// checks. `None` for the floating-point targets, which have no integer range.
fn conv_range(kind: Conv) -> Option<(i128, i128)> {
    Some(match kind {
        Conv::I1 => (i8::MIN as i128, i8::MAX as i128),
        Conv::U1 => (0, u8::MAX as i128),
        Conv::I2 => (i16::MIN as i128, i16::MAX as i128),
        Conv::U2 => (0, u16::MAX as i128),
        Conv::I4 => (i32::MIN as i128, i32::MAX as i128),
        Conv::U4 => (0, u32::MAX as i128),
        Conv::I8 => (i64::MIN as i128, i64::MAX as i128),
        Conv::U8 => (0, u64::MAX as i128),
        Conv::R4 | Conv::R8 | Conv::RUn => return None,
    })
}

/// For an integer-target unchecked `conv.*`, the half-open interval
/// `[lo, hi)` a truncated float source must land in for the result to be
/// defined. The small targets convert through an `int32` and keep its low
/// bits (`(byte)300.0 == 44`, as the integer path narrows), so their interval
/// is `int32`'s; `u4`, `i8` and `u8` are their own ranges. Every bound is an
/// exact power of two (or zero) in `f64`, so an integer-valued truncated
/// source is admitted iff it genuinely fits. `None` for the float targets
/// (`r4`/`r8`/`r.un`), which keep their own handling.
fn conv_float_src_interval(kind: Conv) -> Option<(f64, f64)> {
    let two = |bits: i32| 2f64.powi(bits);
    Some(match kind {
        Conv::I1 | Conv::U1 | Conv::I2 | Conv::U2 | Conv::I4 => (-two(31), two(31)),
        Conv::U4 => (0.0, two(32)),
        Conv::I8 => (-two(63), two(63)),
        Conv::U8 => (0.0, two(64)),
        Conv::R4 | Conv::R8 | Conv::RUn => return None,
    })
}

fn cmp_ints(a: i64, b: i64, op: Cmp, unsigned: bool, bits: u32) -> bool {
    match op {
        Cmp::Eq => a == b,
        Cmp::Gt | Cmp::Lt if unsigned => {
            let (ua, ub) = if bits == 32 {
                (a as u32 as u64, b as u32 as u64)
            } else {
                (a as u64, b as u64)
            };
            match op {
                Cmp::Gt => ua > ub,
                Cmp::Lt => ua < ub,
                Cmp::Eq => unreachable!(),
            }
        }
        Cmp::Gt => a > b,
        Cmp::Lt => a < b,
    }
}
