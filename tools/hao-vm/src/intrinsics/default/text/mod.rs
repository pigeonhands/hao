//! `System.Text` intrinsics (`Encoding` and `StringBuilder`).

use hao::dotnet::il::MemberToken;
use hao::prelude::well_known::{
    AppendInterpolatedStringHandlerMethod, DefaultInterpolatedStringHandlerMethod, EncodingMethod,
    WellKnownMethod,
};

use crate::emul::Emulator;
use crate::intrinsics::{DefaultIntrinsics, Intrinsic};
use crate::value::{TextEncoding, Value};

use super::member_param_count;

mod builder;
mod interp;

pub(crate) use builder::newobj_stringbuilder;

/// `Encoding`, `StringBuilder`, and the two interpolated-string handlers C#
/// lowers `$"..."` to.
pub(super) fn call(
    method: WellKnownMethod,
    emu: &mut Emulator,
    callee: &MemberToken,
    intrinsics: &DefaultIntrinsics,
) -> Option<Intrinsic> {
    use AppendInterpolatedStringHandlerMethod as Nested;
    use DefaultInterpolatedStringHandlerMethod as Flat;
    use EncodingMethod as E;
    use WellKnownMethod as W;
    match method {
        W::StringBuilder(m) => return builder::call(m, emu, callee, intrinsics),
        // The property getters `get_UTF8`/`get_Unicode`/`get_ASCII`.
        W::Encoding(E::GetUtf8) => emu.push(Value::Encoding(TextEncoding::Utf8)),
        W::Encoding(E::GetUnicode) => emu.push(Value::Encoding(TextEncoding::Utf16Le)),
        W::Encoding(E::GetAscii) => emu.push(Value::Encoding(TextEncoding::Ascii)),
        // `GetString(byte[])` or `GetString(byte[], int, int)`.
        W::Encoding(E::GetString | E::GetStringPart) => {
            let s = get_string(emu, callee)?;
            emu.push(Value::Str(s.into()));
        }
        W::Encoding(E::GetBytes) => {
            // GetBytes(string): receiver is the Encoding, arg is the string.
            let text = match emu.pop() {
                Value::Str(s) => s,
                _ => return None,
            };
            let scheme = match emu.pop() {
                Value::Encoding(e) => e,
                _ => return None,
            };
            // Encoding replaces a lone surrogate with U+FFFD, as .NET's does.
            let bytes = scheme.encode(&text.to_string_lossy());
            emu.push(Value::byte_array(&bytes));
        }
        // `StringBuilder.AppendInterpolatedStringHandler(int, int, StringBuilder)`:
        // a handler that forwards into the given builder.
        W::AppendInterpolatedStringHandler(Nested::New) => interp::new_builder(emu)?,
        // `DefaultInterpolatedStringHandler(int, int, ..)`: a handler that
        // accumulates its own string (interpolation whose result is a `string`).
        W::DefaultInterpolatedStringHandler(
            Flat::New | Flat::NewProvider | Flat::NewProviderBuffer,
        ) => interp::new_owned(emu, callee)?,
        W::AppendInterpolatedStringHandler(Nested::AppendLiteral)
        | W::DefaultInterpolatedStringHandler(Flat::AppendLiteral) => interp::append_literal(emu)?,
        // Both the `object` and the generic `<T>` overloads append.
        W::AppendInterpolatedStringHandler(
            Nested::AppendFormatted | Nested::AppendFormattedT | Nested::AppendFormattedStr,
        )
        | W::DefaultInterpolatedStringHandler(
            Flat::AppendFormatted | Flat::AppendFormattedT | Flat::AppendFormattedStr,
        ) => interp::append_formatted(emu, callee)?,
        W::DefaultInterpolatedStringHandler(Flat::ToStringAndClear) => interp::to_string(emu)?,
        _ => return Some(Intrinsic::Unhandled),
    }
    Some(Intrinsic::Applied)
}

/// Evaluates an `Encoding.GetString` call: pops the (optional) `count`/`start`,
/// the byte array, and the `Encoding` receiver, and decodes the slice.
fn get_string(emu: &mut Emulator, callee: &MemberToken) -> Option<String> {
    let has_range = member_param_count(callee) >= 3;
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
    let bytes = array.as_bytes()?;
    let start = usize::try_from(start).ok()?;
    let slice = match count {
        Some(c) => bytes.get(start..start + usize::try_from(c).ok()?)?,
        None => bytes.get(start..)?,
    };
    Some(scheme.decode(slice))
}
