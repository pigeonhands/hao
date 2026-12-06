//! BCL calls the interpreter models directly, instead of executing their bodies.
//!
//! This is the crate's extension point for library support: to teach the
//! interpreter a new BCL method, add an [`Intrinsic`] variant, map it in
//! [`recognize`], and perform its stack effect in [`apply`]. Recognition is by
//! [`WellKnownMethod`] (the declaring type and name), so no method-name strings
//! live here and an in-module method can never be mistaken for a BCL call.
//!
//! Every intrinsic is side-effect-free (pure, or confined to values on the
//! stack), which is what lets the interpreter inline a call's result safely.

use std::cell::RefCell;
use std::rc::Rc;

use hao::dotnet::il::{Instruction, MemberToken, Operand};
use hao::prelude::well_known::{
    BufferMethod, EncodingMethod, MathMethod, MemoryStreamMethod, ObjectMethod,
    RuntimeHelpersMethod, StreamMethod, StringMethod, WellKnownMethod,
};

use crate::emul::Emulator;
use crate::value::{ByteStream, TextEncoding, Value};

/// A BCL call the interpreter evaluates itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Intrinsic {
    /// `RuntimeHelpers.InitializeArray(array, fieldHandle)` — fill `array` from
    /// the FieldRVA bytes of the field named by the preceding `ldtoken`.
    InitializeArray,
    /// An `Encoding` property getter (`get_UTF8`/`get_Unicode`/`get_ASCII`).
    Encoding(TextEncoding),
    /// `Encoding.GetString(byte[])` or `GetString(byte[], int, int)`.
    GetString,
    /// `string.Intern(string)` — identity.
    Intern,
    /// The base `object..ctor()`: the call every in-module constructor makes on
    /// its receiver. A known no-op (it doesn't mutate the instance observably),
    /// so it's modeled here rather than left to the generic [`unmodeled_call`]
    /// fallback, which would conservatively bail on the object receiver.
    BaseCtor,
    /// `Stream.get_Length` on a modeled `MemoryStream`.
    StreamLength,
    /// `Stream.ReadByte` — read one byte and advance (or -1 at end).
    StreamRead1,
    /// `Stream.Read(byte[], int, int)` — read into a buffer and advance.
    StreamReadBuf,
    /// `Stream.Write(byte[], int, int)` — write from a buffer and advance.
    StreamWrite,
    /// `Math.Max(int, int)` / `Math.Min(int, int)` / `Math.Abs(int)`, computed.
    MathMax,
    MathMin,
    MathAbs,
    /// `string.get_Length` — the UTF-16 code-unit count.
    StringLength,
    /// `string.get_Chars(int)` — the UTF-16 code unit at an index, as an `i32`.
    StringChar,
    /// `Buffer.BlockCopy(src, srcOff, dst, dstOff, count)` — copy bytes between
    /// byte arrays (our one-byte-per-element model makes byte offsets indices).
    BlockCopy,
}

/// The intrinsic a call targets, by the [`WellKnownMethod`] it resolves to.
pub(crate) fn recognize(insn: &Instruction) -> Option<Intrinsic> {
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    use WellKnownMethod as W;
    Some(match token.well_known_method()? {
        W::RuntimeHelpers(RuntimeHelpersMethod::InitializeArray) => Intrinsic::InitializeArray,
        W::Encoding(EncodingMethod::GetUtf8) => Intrinsic::Encoding(TextEncoding::Utf8),
        W::Encoding(EncodingMethod::GetUnicode) => Intrinsic::Encoding(TextEncoding::Utf16Le),
        W::Encoding(EncodingMethod::GetAscii) => Intrinsic::Encoding(TextEncoding::Ascii),
        W::Encoding(EncodingMethod::GetString | EncodingMethod::GetStringPart) => {
            Intrinsic::GetString
        }
        W::String(StringMethod::Intern) => Intrinsic::Intern,
        W::String(StringMethod::GetLength) => Intrinsic::StringLength,
        W::String(StringMethod::GetChars) => Intrinsic::StringChar,
        W::Buffer(BufferMethod::BlockCopy) => Intrinsic::BlockCopy,
        W::Object(ObjectMethod::Ctor) => Intrinsic::BaseCtor,
        W::Stream(StreamMethod::GetLength) => Intrinsic::StreamLength,
        W::Stream(StreamMethod::ReadByte) => Intrinsic::StreamRead1,
        W::Stream(StreamMethod::Read) => Intrinsic::StreamReadBuf,
        W::Stream(StreamMethod::Write) => Intrinsic::StreamWrite,
        W::Math(MathMethod::MaxI32) => Intrinsic::MathMax,
        W::Math(MathMethod::MinI32) => Intrinsic::MathMin,
        W::Math(MathMethod::AbsI32) => Intrinsic::MathAbs,
        _ => return None,
    })
}

/// The generic fallback for a `call`/`callvirt`/`newobj` the interpreter doesn't
/// model and whose body it can't execute (a BCL method — no IL in the module).
/// It consumes the arguments per the call's signature and yields the result as
/// [`Value::Unknown`], so an unmodeled call degrades gracefully instead of
/// rejecting the whole method — the "emulate arbitrary IL" path for calls.
///
/// It returns `None` (abandoning the evaluation) only when an argument is a
/// mutable reference we track (array, object, stream, managed pointer): such a
/// call could mutate that state, and proceeding on the stale value would be
/// unsound. Scalars, strings, null and already-unknown values are safe to drop.
///
/// For `newobj` (`is_newobj`), there is no receiver and the freshly-made object
/// is pushed as `Unknown`; otherwise an instance call's receiver is popped too
/// and a non-void result is pushed as `Unknown`.
pub(crate) fn unmodeled_call(
    insn: &Instruction,
    emu: &mut Emulator,
    is_newobj: bool,
) -> Option<()> {
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let sig = token.method_sig()?;
    let pops = sig.params.len() + usize::from(sig.has_this() && !is_newobj);
    let mut touches_tracked_ref = false;
    for _ in 0..pops {
        if is_mutable_ref(&emu.pop()) {
            touches_tracked_ref = true;
        }
    }
    if touches_tracked_ref {
        return None;
    }
    if is_newobj || !sig.ret.is_void() {
        emu.push(Value::Unknown);
    }
    Some(())
}

/// Whether `value` is a reference to state the interpreter tracks and an
/// unmodeled call could mutate behind our back.
fn is_mutable_ref(value: &Value) -> bool {
    matches!(
        value,
        Value::Array(_)
            | Value::Object(_)
            | Value::Stream(_)
            | Value::ElemRef(..)
            | Value::FieldRef(..)
            | Value::LocalRef(_)
    )
}

/// Performs a recognized intrinsic's stack effect. `code`/`pc` locate the call
/// (InitializeArray reads the field in the preceding `ldtoken`). Returns `None`
/// to abandon the whole evaluation (an argument it needed wasn't known).
pub(crate) fn apply(
    intrinsic: Intrinsic,
    emu: &mut Emulator,
    insn: &Instruction,
    code: &[Instruction],
    pc: usize,
) -> Option<()> {
    match intrinsic {
        Intrinsic::InitializeArray => {
            emu.pop(); // the field handle
            let array = emu.pop();
            if let (Value::Array(a), Some(bytes)) = (array, field_rva_before(code, pc)) {
                fill_array(&a, &bytes);
            }
        }
        Intrinsic::Encoding(scheme) => emu.push(Value::Encoding(scheme)),
        // `string.Intern(s)` returns the same string: leave it on the stack.
        Intrinsic::Intern => {}
        Intrinsic::GetString => {
            let s = get_string(emu, insn)?;
            emu.push(Value::Str(s));
        }
        // `object..ctor()`: pop the receiver; no modeled effect.
        Intrinsic::BaseCtor => {
            emu.pop();
        }
        // `Stream.get_Length` returns `i64`.
        Intrinsic::StreamLength => match emu.pop() {
            Value::Stream(s) => emu.push(Value::I64(s.borrow().len() as i64)),
            _ => return None,
        },
        Intrinsic::StreamRead1 => match emu.pop() {
            Value::Stream(s) => {
                let byte = s.borrow_mut().read_byte();
                emu.push(Value::I32(byte));
            }
            _ => return None,
        },
        Intrinsic::StreamReadBuf => {
            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let (buffer, stream) = (emu.pop(), emu.pop());
            let (Value::Array(dst), Value::Stream(s)) = (buffer, stream) else {
                return None;
            };
            let mut n = 0usize;
            for k in 0..count {
                let byte = s.borrow_mut().read_byte();
                if byte < 0 {
                    break; // end of stream
                }
                match dst.borrow_mut().get_mut(offset + k) {
                    Some(slot) => *slot = Value::I32(byte),
                    None => break, // past the destination buffer
                }
                n += 1;
            }
            emu.push(Value::I32(n as i32));
        }
        Intrinsic::StreamWrite => {
            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
            let offset = usize::try_from(emu.pop().as_i32()?).ok()?;
            let (buffer, stream) = (emu.pop(), emu.pop());
            let (Value::Array(src), Value::Stream(s)) = (buffer, stream) else {
                return None;
            };
            for k in 0..count {
                // Read the source byte (borrow released before the stream write,
                // so a stream written from its own buffer doesn't double-borrow).
                let byte = src
                    .borrow()
                    .get(offset + k)
                    .and_then(|v| v.as_i32())
                    .unwrap_or(0) as u8;
                s.borrow_mut().write_byte(byte)?;
            }
        }
        // `Math.Max`/`Min` pop two ints (second arg on top); `Abs` pops one.
        Intrinsic::MathMax => {
            let b = emu.pop().as_i32()?;
            let a = emu.pop().as_i32()?;
            emu.push(Value::I32(a.max(b)));
        }
        Intrinsic::MathMin => {
            let b = emu.pop().as_i32()?;
            let a = emu.pop().as_i32()?;
            emu.push(Value::I32(a.min(b)));
        }
        Intrinsic::MathAbs => {
            let a = emu.pop().as_i32()?;
            emu.push(Value::I32(a.wrapping_abs()));
        }
        Intrinsic::StringLength => match emu.pop() {
            Value::Str(s) => emu.push(Value::I32(s.encode_utf16().count() as i32)),
            _ => return None,
        },
        Intrinsic::StringChar => {
            let index = usize::try_from(emu.pop().as_i32()?).ok()?;
            match emu.pop() {
                Value::Str(s) => {
                    let unit = s.encode_utf16().nth(index)?;
                    emu.push(Value::I32(unit as i32));
                }
                _ => return None,
            }
        }
        Intrinsic::BlockCopy => {
            // BlockCopy(src, srcOffset, dst, dstOffset, count)
            let count = usize::try_from(emu.pop().as_i32()?).ok()?;
            let dst_off = usize::try_from(emu.pop().as_i32()?).ok()?;
            let dst = emu.pop();
            let src_off = usize::try_from(emu.pop().as_i32()?).ok()?;
            let src = emu.pop();
            let (Value::Array(dst), Value::Array(src)) = (dst, src) else {
                return None;
            };
            // Snapshot the source slice first, so a copy within one array (src ==
            // dst) doesn't read values it has already overwritten.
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
        }
    }
    Some(())
}

/// Whether `insn` is a modeled `MemoryStream` constructor (`MemoryStream(byte[])`
/// or the writable `MemoryStream(byte[], bool)`).
///
/// [`MemberToken::well_known_method`] resolves overloads by name only, so every
/// `MemoryStream` `.ctor` collapses to the first-declared one; matching all three
/// ctor variants recognizes any of them regardless of declaration order. The
/// read/write split is decided later from the actual argument count, which is
/// signature-accurate.
pub(crate) fn is_memorystream_ctor(insn: &Instruction) -> bool {
    matches!(
        &insn.operand,
        Operand::Token(t) if matches!(
            t.well_known_method(),
            Some(WellKnownMethod::MemoryStream(
                MemoryStreamMethod::New
                    | MemoryStreamMethod::NewBytes
                    | MemoryStreamMethod::NewFromArrayWritable
            ))
        )
    )
}

/// Handles a modeled `MemoryStream` ctor, distinguished by argument count (the
/// overloads are name-collapsed, so [`is_memorystream_ctor`] can't tell them
/// apart): `MemoryStream()` is an empty growable writable stream;
/// `MemoryStream(byte[])` is read-only over the array; `MemoryStream(byte[], bool)`
/// takes its writable flag. The backing storage is shared, so writes land in the
/// `byte[]` the caller keeps.
pub(crate) fn newobj_stream(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let (buf, writable) = match member_param_count(insn) {
        // `MemoryStream()` — empty, growable, writable.
        0 => (Rc::new(RefCell::new(Vec::new())), true),
        // `MemoryStream(byte[])` / `MemoryStream(byte[], bool)` — the optional
        // trailing `bool` (on top of the array) is the writable flag.
        n => {
            let writable = if n >= 2 {
                emu.pop().as_i32()? != 0
            } else {
                false
            };
            match emu.pop() {
                Value::Array(a) => (a, writable),
                _ => return None,
            }
        }
    };
    emu.push(Value::Stream(Rc::new(RefCell::new(ByteStream::new(
        buf, writable,
    )))));
    Some(())
}

/// Evaluates an `Encoding.GetString` call: pops the (optional) `count`/`start`,
/// the byte array, and the `Encoding` receiver, and decodes the slice.
fn get_string(emu: &mut Emulator, insn: &Instruction) -> Option<String> {
    let has_range = member_param_count(insn) >= 3;
    let (start, count) = if has_range {
        let count = emu.pop().as_i32()?;
        let start = emu.pop().as_i32()?;
        (start, Some(count))
    } else {
        (0, None)
    };
    let array = emu.pop();
    let scheme = match emu.pop() {
        Value::Encoding(e) => e,
        _ => return None,
    };
    let bytes = array_bytes(&array)?;
    let start = usize::try_from(start).ok()?;
    let slice = match count {
        Some(c) => bytes.get(start..start + usize::try_from(c).ok()?)?,
        None => bytes.get(start..)?,
    };
    Some(scheme.decode(slice))
}

/// The low byte of each element of a byte array value.
fn array_bytes(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Array(a) => Some(
            a.borrow()
                .iter()
                .map(|v| v.as_i32().unwrap_or(0) as u8)
                .collect(),
        ),
        _ => None,
    }
}

/// The declared parameter count (excluding `this`) of a call's target.
fn member_param_count(insn: &Instruction) -> usize {
    match &insn.operand {
        Operand::Token(token) => token.method_sig().map_or(0, |s| s.params.len()),
        _ => 0,
    }
}

/// The FieldRVA bytes of the field in the `ldtoken` immediately before `pc`.
fn field_rva_before(code: &[Instruction], pc: usize) -> Option<Vec<u8>> {
    let prev = code.get(pc.checked_sub(1)?)?;
    if prev.opcode != hao::dotnet::il::OpCode::Ldtoken {
        return None;
    }
    match &prev.operand {
        Operand::Token(MemberToken::Field(f)) => f.get().initial_value.clone(),
        _ => None,
    }
}

/// Fills `array` with `bytes`, unpacking little-endian per the element width
/// implied by `bytes.len() / array.len()` (1/2/4 → i32, 8 → i64).
fn fill_array(array: &crate::value::Array, bytes: &[u8]) {
    let mut a = array.borrow_mut();
    if a.is_empty() {
        return;
    }
    let width = bytes.len() / a.len();
    for (i, slot) in a.iter_mut().enumerate() {
        let start = i * width;
        let chunk = match bytes.get(start..start + width) {
            Some(c) => c,
            None => break,
        };
        *slot = match width {
            1 => Value::I32(chunk[0] as i32),
            2 => Value::I32(u16::from_le_bytes([chunk[0], chunk[1]]) as i32),
            4 => Value::I32(i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])),
            8 => Value::I64(i64::from_le_bytes(chunk.try_into().unwrap())),
            _ => Value::Unknown,
        };
    }
}
