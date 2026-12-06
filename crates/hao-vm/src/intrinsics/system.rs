//! Core `System` intrinsics: `Math`, `Buffer`, `String`, `Object`.

use hao::prelude::well_known::{BufferMethod, MathMethod, ObjectMethod, StringMethod};

use crate::emul::Emulator;
use crate::value::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    /// `Math.Max(int, int)` / `Math.Min(int, int)` / `Math.Abs(int)`, computed.
    MathMax,
    MathMin,
    MathAbs,
    /// `Buffer.BlockCopy(src, srcOff, dst, dstOff, count)` — copy bytes between
    /// byte arrays (our one-byte-per-element model makes byte offsets indices).
    BlockCopy,
    /// `string.Intern(string)` — identity.
    Intern,
    /// `string.get_Length` — the UTF-16 code-unit count.
    StringLength,
    /// `string.get_Chars(int)` — the UTF-16 code unit at an index, as an `i32`.
    StringChar,
    /// The base `object..ctor()` every in-module constructor calls on its
    /// receiver — a known no-op, modeled so the generic fallback doesn't
    /// conservatively bail on the object receiver.
    BaseCtor,
}

pub(super) fn math(m: MathMethod) -> Option<Op> {
    match m {
        MathMethod::MaxI32 => Some(Op::MathMax),
        MathMethod::MinI32 => Some(Op::MathMin),
        MathMethod::AbsI32 => Some(Op::MathAbs),
    }
}

pub(super) fn buffer(m: BufferMethod) -> Option<Op> {
    match m {
        BufferMethod::BlockCopy => Some(Op::BlockCopy),
        _ => None,
    }
}

pub(super) fn string(m: StringMethod) -> Option<Op> {
    match m {
        StringMethod::Intern => Some(Op::Intern),
        StringMethod::GetLength => Some(Op::StringLength),
        StringMethod::GetChars => Some(Op::StringChar),
        _ => None,
    }
}

pub(super) fn object(m: ObjectMethod) -> Option<Op> {
    match m {
        ObjectMethod::Ctor => Some(Op::BaseCtor),
        _ => None,
    }
}

pub(super) fn apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        // `Math.Max`/`Min` pop two ints (second arg on top); `Abs` pops one.
        Op::MathMax => {
            let b = emu.pop().as_i32()?;
            let a = emu.pop().as_i32()?;
            emu.push(Value::I32(a.max(b)));
        }
        Op::MathMin => {
            let b = emu.pop().as_i32()?;
            let a = emu.pop().as_i32()?;
            emu.push(Value::I32(a.min(b)));
        }
        Op::MathAbs => {
            let a = emu.pop().as_i32()?;
            emu.push(Value::I32(a.wrapping_abs()));
        }
        Op::BlockCopy => block_copy(emu)?,
        // `string.Intern(s)` returns the same string: leave it on the stack.
        Op::Intern => {}
        Op::StringLength => match emu.pop() {
            Value::Str(s) => emu.push(Value::I32(s.encode_utf16().count() as i32)),
            _ => return None,
        },
        Op::StringChar => {
            let index = usize::try_from(emu.pop().as_i32()?).ok()?;
            match emu.pop() {
                Value::Str(s) => {
                    let unit = s.encode_utf16().nth(index)?;
                    emu.push(Value::I32(unit as i32));
                }
                _ => return None,
            }
        }
        // `object..ctor()`: pop the receiver; no modeled effect.
        Op::BaseCtor => {
            emu.pop();
        }
    }
    Some(())
}

/// `Buffer.BlockCopy(src, srcOffset, dst, dstOffset, count)`: copy `count`
/// elements from `src[srcOffset..]` into `dst[dstOffset..]` (our one-byte-per
/// -element model makes byte offsets element indices).
fn block_copy(emu: &mut Emulator) -> Option<()> {
    let count = usize::try_from(emu.pop().as_i32()?).ok()?;
    let dst_off = usize::try_from(emu.pop().as_i32()?).ok()?;
    let dst = emu.pop();
    let src_off = usize::try_from(emu.pop().as_i32()?).ok()?;
    let src = emu.pop();
    let (Value::Array(dst), Value::Array(src)) = (dst, src) else {
        return None;
    };
    // Snapshot the source slice first, so a copy within one array (src == dst)
    // doesn't read values it has already overwritten.
    let slice: Vec<Value> = {
        let s = src.borrow();
        (0..count)
            .map(|k| s.get(src_off + k).cloned().unwrap_or(Value::I32(0)))
            .collect()
    };
    let mut d = dst.borrow_mut();
    for (k, v) in slice.into_iter().enumerate() {
        if let Some(slot) = d.get_mut(dst_off + k) {
            *slot = v;
        }
    }
    Some(())
}
