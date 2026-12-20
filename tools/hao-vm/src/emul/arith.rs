//! The emulator's arithmetic: binary and bitwise operations, shifts,
//! comparisons and conversions over known values.

use super::Emulator;
use crate::value::{FloatWidth, Value};

impl Emulator {
    pub(super) fn bin(
        &mut self,
        fi: impl Fn(i32, i32) -> Option<i32>,
        fl: impl Fn(i64, i64) -> Option<i64>,
        fd: impl Fn(f64, f64) -> Option<f64>,
    ) {
        let b = self.pop();
        let a = self.pop();
        let r = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => fi(*x, *y).map(Value::I32),
            (Value::I64(x), Value::I64(y)) => fl(*x, *y).map(Value::I64),
            (Value::F64(x, wx), Value::F64(y, wy)) => {
                fd(*x, *y).map(|r| Value::F64(r, wx.join(*wy)))
            }
            _ => None,
        };
        self.push(r.unwrap_or(Value::Unknown));
    }

    pub(super) fn bitwise(&mut self, fi: impl Fn(i32, i32) -> i32, fl: impl Fn(i64, i64) -> i64) {
        let b = self.pop();
        let a = self.pop();
        let r = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => Value::I32(fi(*x, *y)),
            (Value::I64(x), Value::I64(y)) => Value::I64(fl(*x, *y)),
            _ => Value::Unknown,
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
        let r = match (&a, &b) {
            (Value::I32(x), Value::I32(y)) => {
                Some(cmp_ints(*x as i64, *y as i64, op, unsigned, 32))
            }
            (Value::I64(x), Value::I64(y)) => Some(cmp_ints(*x, *y, op, unsigned, 64)),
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
            // References compare by identity. `cgt.un` against `null` is how
            // C# writes `x != null`.
            _ => match op {
                Cmp::Eq => a.same_reference(&b),
                Cmp::Gt if unsigned && b == Value::Null => match &a {
                    Value::Null => Some(false),
                    a => a.is_reference().then_some(true),
                },
                _ => None,
            },
        };
        self.push(match r {
            Some(b) => Value::I32(b as i32),
            None => Value::Unknown,
        });
    }

    pub(super) fn conv(&mut self, kind: Conv) {
        let v = self.pop();
        // A known float converting to an integer target truncates toward zero
        // (C# `(int)3.9 == 3`, `(int)-3.9 == -3`), then narrows exactly as the
        // integer-source path below (`as i8 as i32`, …). `conv.*` (non-`.ovf`)
        // leaves the result *unspecified* for a NaN/±inf source or a truncated
        // value that doesn't fit the intermediate integer width (int32 for the
        // `I32`-producing conversions, int64 for `i8`/`u8`), so we *decline*
        // (push `Unknown`) there rather than emit a wrong constant — this only
        // ADDS definitely-correct folds. Float *targets* (`r4`/`r8`/`r.un`)
        // have no interval and fall through to the shared path, which already
        // handles a float source.
        if let (Value::F64(f, _), Some((lo, hi))) = (&v, conv_float_src_interval(kind)) {
            let t = f.trunc();
            // The bounds comparisons reject NaN and ±inf (every comparison with
            // NaN is false, and ±inf falls outside the half-open interval), so
            // the else-branch covers both non-finite and out-of-range.
            let r = if lo <= t && t < hi {
                let s = t as i128;
                match kind {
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
                }
            } else {
                Value::Unknown
            };
            self.push(r);
            return;
        }
        let as_i64 = v.as_i64();
        let as_f = match &v {
            Value::F64(f, _) => Some(*f),
            _ => as_i64.map(|i| i as f64),
        };
        let r = match kind {
            Conv::I1 => as_i64.map(|i| Value::I32(i as i8 as i32)),
            Conv::U1 => as_i64.map(|i| Value::I32(i as u8 as i32)),
            Conv::I2 => as_i64.map(|i| Value::I32(i as i16 as i32)),
            Conv::U2 => as_i64.map(|i| Value::I32(i as u16 as i32)),
            Conv::I4 => as_i64.map(|i| Value::I32(i as i32)),
            Conv::U4 => as_i64.map(|i| Value::I32(i as u32 as i32)),
            Conv::I8 => as_i64.map(Value::I64),
            // `conv.u8` zero-extends a 32-bit source (treats it as unsigned), unlike
            // `conv.i8` which sign-extends; from int64 it is the identity.
            Conv::U8 => match &v {
                Value::I32(x) => Some(Value::I64((*x as u32) as i64)),
                Value::I64(x) => Some(Value::I64(*x)),
                _ => None,
            },
            Conv::R4 => as_f.map(|f| Value::F64(f, FloatWidth::R4)),
            Conv::R8 => as_f.map(|f| Value::F64(f, FloatWidth::R8)),
            // `conv.r.un` reads the integer source as *unsigned* before widening to
            // f64: `conv.r.un` of int32 `-1` is `4294967295.0`, not `-1.0` (the
            // signed `as_i64` path). A float source keeps its value and width.
            Conv::RUn => match &v {
                Value::F64(f, w) => Some(Value::F64(*f, *w)),
                Value::I32(x) => Some(Value::F64(*x as u32 as f64, FloatWidth::R8)),
                Value::I64(x) => Some(Value::F64(*x as u64 as f64, FloatWidth::R8)),
                _ => None,
            },
        };
        self.push(r.unwrap_or(Value::Unknown));
    }

    /// Overflow-checked conversion (`conv.ovf.*`). .NET throws `OverflowException`
    /// when the source doesn't fit the target, so this folds only when the value is
    /// provably in range and otherwise *declines* (pushes `Unknown`) — never the
    /// silent truncation of [`conv`](Self::conv). `src_unsigned` is the `.un` form,
    /// where the source bits are read as unsigned.
    pub(super) fn conv_ovf(&mut self, kind: Conv, src_unsigned: bool) {
        let v = self.pop();
        // Only a known integer source can be range-checked; floats/unknown decline.
        let src: Option<i128> = match (&v, src_unsigned) {
            (Value::I32(x), false) => Some(*x as i128),
            (Value::I64(x), false) => Some(*x as i128),
            (Value::I32(x), true) => Some(*x as u32 as i128),
            (Value::I64(x), true) => Some(*x as u64 as i128),
            _ => None,
        };
        let (Some(s), Some((lo, hi))) = (src, conv_range(kind)) else {
            self.push(Value::Unknown);
            return;
        };
        if s < lo || s > hi {
            self.push(Value::Unknown); // out of range: the CLR would throw here.
            return;
        }
        let r = match kind {
            Conv::I1 | Conv::U1 | Conv::I2 | Conv::U2 | Conv::I4 => Value::I32(s as i32),
            Conv::U4 => Value::I32(s as u32 as i32),
            Conv::I8 => Value::I64(s as i64),
            Conv::U8 => Value::I64(s as u64 as i64),
            Conv::R4 | Conv::R8 | Conv::RUn => {
                unreachable!("conv.ovf has no floating-point target")
            }
        };
        self.push(r);
    }
}

#[derive(Clone, Copy)]
pub(super) enum Cmp {
    Eq,
    Gt,
    Lt,
}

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

/// For an integer-target non-`.ovf` `conv.*`, the half-open interval
/// `[min, -min)` as `f64` that a truncated float source must land in to fold —
/// the range of the *signed intermediate* the conversion produces before any
/// narrowing (int32 for the `I32`-yielding conversions, int64 for `i8`/`u8`),
/// not the final small type (whose out-of-range bits are masked, as on the
/// integer path). Both bounds are exact powers of two in `f64`, so an
/// integer-valued truncated source is admitted iff it genuinely fits. `None`
/// for the float targets (`r4`/`r8`/`r.un`), which keep their own handling.
fn conv_float_src_interval(kind: Conv) -> Option<(f64, f64)> {
    let min = match kind {
        Conv::I1 | Conv::U1 | Conv::I2 | Conv::U2 | Conv::I4 | Conv::U4 => i32::MIN as f64,
        Conv::I8 | Conv::U8 => i64::MIN as f64,
        Conv::R4 | Conv::R8 | Conv::RUn => return None,
    };
    Some((min, -min))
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
