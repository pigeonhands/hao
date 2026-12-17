//! The modeled `System.Text.StringBuilder`.

use hao::dotnet::il::{Instruction, Operand};
use hao::dotnet::signature::TypeSig;
use hao::prelude::well_known::{StringBuilderMethod, WellKnownMethod};

use crate::emul::Emulator;
use crate::value::{Native, NativeObject, ObjectVirtual, Value, VirtualDispatch};

use super::super::{first_param_is, member_param_count};

/// A modeled [`System.Text.StringBuilder`], holding its accumulated text.
#[derive(Debug, Default)]
pub struct StringBuilder {
    /// The text built so far.
    pub text: String,
}

impl NativeObject for StringBuilder {
    fn type_name(&self) -> &'static str {
        "StringBuilder"
    }

    fn as_object_virtual(&self) -> Option<&dyn VirtualDispatch<ObjectVirtual>> {
        Some(self)
    }
}

impl VirtualDispatch<ObjectVirtual> for StringBuilder {
    fn dispatch(&self, method: ObjectVirtual, _args: &[Value]) -> Option<Value> {
        match method {
            ObjectVirtual::ToString => Some(Value::Str(self.text.clone())),
        }
    }
}

/// `StringBuilder.Append(x)`: pops the argument and the builder, appends the
/// argument's text form, and pushes the builder back (the call returns `this`).
/// The `Append` overloads collapse by name, so the argument is rendered from its
/// value — except `Append(char)` vs `Append(int)`, both one `I32` on the stack,
/// which are told apart by the declared parameter type.
pub(super) fn append(emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    let arg = emu.pop();
    let sb = emu.pop().as_native()?;
    // `Append(ref AppendInterpolatedStringHandler)` is the sink of an interpolated
    // string: the handler already appended into this builder, so the call is a
    // no-op returning it. A handler is passed by reference (a `&local` or the
    // handler object), never a value we would otherwise stringify.
    if matches!(arg, Value::LocalRef(_) | Value::Native(_)) {
        emu.push(Value::Native(sb));
        return Some(());
    }
    let text = match arg {
        Value::Str(s) => s,
        Value::I32(n) if first_param_is(insn, &TypeSig::CHAR) => {
            char::from_u32(n as u32)?.to_string()
        }
        Value::I32(n) => n.to_string(),
        Value::I64(n) => n.to_string(),
        Value::F64(n, _) => n.to_string(),
        // Appending an unknown (or null) would silently corrupt the result, so
        // abandon the fold rather than build a wrong string.
        _ => return None,
    };
    sb.with_mut::<StringBuilder, _>(|b| b.text.push_str(&text))?;
    emu.push(Value::Native(sb));
    Some(())
}

/// Whether `insn` constructs a `StringBuilder` (`new StringBuilder()` or
/// `new StringBuilder(string)`). Like the `MemoryStream` ctors, the overloads
/// collapse by name, so both variants are matched and the argument count decides.
pub(crate) fn is_stringbuilder_ctor(insn: &Instruction) -> bool {
    use StringBuilderMethod as S;
    matches!(
        &insn.operand,
        Operand::Token(t) if matches!(
            t.well_known_method(),
            Some(WellKnownMethod::StringBuilder(S::New | S::NewStr))
        )
    )
}

/// Handles `newobj StringBuilder(..)`: `StringBuilder()` is empty;
/// `StringBuilder(string)` seeds the text; `StringBuilder(int)` (a capacity) is
/// an empty builder. Pushes the new builder.
pub(crate) fn newobj_stringbuilder(insn: &Instruction, emu: &mut Emulator) -> Option<()> {
    let text = if member_param_count(insn) >= 1 {
        match emu.pop() {
            Value::Str(s) => s,             // StringBuilder(string)
            Value::I32(_) => String::new(), // StringBuilder(int capacity)
            _ => return None,
        }
    } else {
        String::new()
    };
    emu.push(Value::Native(Native::new(StringBuilder { text })));
    Some(())
}

/// `StringBuilder.AppendLine()` / `AppendLine(string)`.
pub(super) fn append_line(emu: &mut Emulator, insn: &Instruction) -> Option<()> {
    // AppendLine() or AppendLine(string); "\n" is used for the newline
    // (this VM and the user's targets run on Linux).
    let text = if member_param_count(insn) >= 1 {
        match emu.pop() {
            Value::Str(s) => s,
            _ => return None,
        }
    } else {
        String::new()
    };
    let sb = emu.pop().as_native()?;
    sb.with_mut::<StringBuilder, _>(|b| {
        b.text.push_str(&text);
        b.text.push('\n');
    })?;
    emu.push(Value::Native(sb)); // fluent: returns the same builder
    Some(())
}

/// `StringBuilder.Insert(int, string)`.
pub(super) fn insert(emu: &mut Emulator) -> Option<()> {
    // Insert(int index, string value): stack is [sb, index, value].
    let value = match emu.pop() {
        Value::Str(s) => s,
        _ => return None,
    };
    let index = usize::try_from(emu.pop().as_i32()?).ok()?;
    let sb = emu.pop().as_native()?;
    let inserted = sb.with_mut::<StringBuilder, _>(|b| {
        // A bad index would throw at runtime (and `insert_str` would
        // panic), so only insert when it is a valid boundary.
        let ok = index <= b.text.len() && b.text.is_char_boundary(index);
        if ok {
            b.text.insert_str(index, &value);
        }
        ok
    })?;
    if !inserted {
        return None;
    }
    emu.push(Value::Native(sb)); // fluent: returns the same builder
    Some(())
}

/// `StringBuilder.Clear()`.
pub(super) fn clear(emu: &mut Emulator) -> Option<()> {
    let sb = emu.pop().as_native()?;
    sb.with_mut::<StringBuilder, _>(|b| b.text.clear())?;
    emu.push(Value::Native(sb));
    Some(())
}

/// `StringBuilder.ToString()`.
pub(super) fn to_string(emu: &mut Emulator) -> Option<()> {
    let sb = emu.pop().as_native()?;
    let text = sb.with::<StringBuilder, _>(|b| b.text.clone())?;
    emu.push(Value::Str(text));
    Some(())
}
