//! C#'s interpolated-string handlers: `StringBuilder.AppendInterpolatedStringHandler`
//! (forwarding into a builder) and `DefaultInterpolatedStringHandler` (owning its
//! text).

use hao::dotnet::il::MemberToken;

use crate::emul::Emulator;
use crate::value::{Native, NativeObject, Value, VmString};

use hao::dotnet::signature::TypeSig;

use super::super::render::render;
use super::super::{member_param_count, method_type_arg};
use super::builder::StringBuilder;

/// `AppendInterpolatedStringHandler..ctor(int, int, StringBuilder)`.
pub(super) fn new_builder(emu: &mut Emulator) -> Option<()> {
    // .ctor(int literalLength, int formattedCount, StringBuilder target)
    // on a `&handler` local; stack is [&handler, litLen, fmtCount, target].
    let target = emu.pop().into_native()?;
    let _formatted_count = emu.pop().as_i32()?;
    let _literal_length = emu.pop().as_i32()?;
    let slot = pop_local_ref(emu)?;
    let handler = InterpHandler {
        sink: InterpSink::Builder(target),
    };
    emu.set_local(slot, Value::Native(Native::new(handler)));
    Some(())
}

/// `DefaultInterpolatedStringHandler..ctor(int, int, ..)`.
pub(super) fn new_owned(emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    // .ctor(int literalLength, int formattedCount, [IFormatProvider, Span])
    // on a `&handler` local. We grow dynamically, so the sizes and any
    // culture/span args are consumed and ignored.
    for _ in 0..member_param_count(callee) {
        emu.pop();
    }
    let slot = pop_local_ref(emu)?;
    let handler = InterpHandler {
        sink: InterpSink::Owned(Vec::new()),
    };
    emu.set_local(slot, Value::Native(Native::new(handler)));
    Some(())
}

/// Either handler's `AppendLiteral(string)`.
pub(super) fn append_literal(emu: &mut Emulator) -> Option<()> {
    let literal = match emu.pop() {
        Value::Str(s) => s,
        _ => return None,
    };
    interp_append(emu, literal.units())?;
    Some(())
}

/// Either handler's `AppendFormatted(..)`.
pub(super) fn append_formatted(emu: &mut Emulator, callee: &MemberToken) -> Option<()> {
    // Only the one-value `AppendFormatted<T>(T)`/`(string)` fold; the alignment
    // and format overloads (`$"{x,5}"`, `$"{x:N0}"`, `(object, int, string)`) bail.
    callee.with_method_sig(|sig| {
        let params = &sig.params;
        let [param] = params.as_slice() else {
            return None;
        };
        // `T` is the call's generic argument: whether a stacked `I32` was a `char`,
        // `bool`, `int` or `uint` decides its text.
        let ty = match param {
            TypeSig::MVar(_) => method_type_arg(callee, 0)?,
            other => other.clone(),
        };
        let text = render(&emu.pop(), &ty)?;
        interp_append(emu, text.units())?;
        Some(())
    })?
}

/// `DefaultInterpolatedStringHandler.ToStringAndClear()`.
pub(super) fn to_string(emu: &mut Emulator) -> Option<()> {
    // ToStringAndClear() on an owned handler: take its accumulated text.
    let slot = pop_local_ref(emu)?;
    let taken = emu.local(slot).with_native_mut(InterpHandler::take_owned)?;
    emu.push(Value::Str(VmString::from_units(taken?)));
    Some(())
}

fn pop_local_ref(emu: &mut Emulator) -> Option<usize> {
    match emu.pop() {
        Value::LocalRef(slot) => Some(slot),
        _ => None,
    }
}

/// Pops a `&handler` local-ref and appends `text` to whatever it writes into.
fn interp_append(emu: &mut Emulator, text: &[u16]) -> Option<()> {
    let slot = pop_local_ref(emu)?;
    emu.local(slot)
        .with_native_mut(|h: &mut InterpHandler| h.append(text))?
        .then_some(())
}

/// The destination an interpolated-string handler writes into.
enum InterpSink {
    /// Forward into a target `StringBuilder` (the nested handler).
    Builder(Native),
    /// Accumulate owned UTF-16 text (`DefaultInterpolatedStringHandler`).
    Owned(Vec<u16>),
}

/// A modeled interpolated-string handler: `AppendLiteral`/`AppendFormatted` grow
/// its [`InterpSink`], matching the real handler's behaviour.
struct InterpHandler {
    sink: InterpSink,
}

impl InterpHandler {
    /// Appends `text` to the sink; `false` only if a `Builder` sink's target
    /// isn't actually a `StringBuilder`.
    fn append(&mut self, text: &[u16]) -> bool {
        match &mut self.sink {
            InterpSink::Owned(buf) => {
                buf.extend(text);
                true
            }
            InterpSink::Builder(sb) => sb
                .with_mut::<StringBuilder, _>(|b| b.text.extend(text))
                .is_some(),
        }
    }

    /// Takes the accumulated string of an owned handler, or `None` for a builder
    /// handler (whose result lives in its target instead).
    fn take_owned(&mut self) -> Option<Vec<u16>> {
        match &mut self.sink {
            InterpSink::Owned(buf) => Some(std::mem::take(buf)),
            InterpSink::Builder(_) => None,
        }
    }
}

impl std::fmt::Debug for InterpHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InterpolatedStringHandler")
    }
}

impl NativeObject for InterpHandler {
    fn type_name(&self) -> &'static str {
        "InterpolatedStringHandler"
    }
}
