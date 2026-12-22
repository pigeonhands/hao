//! Composite formatting: `String.Format` and `StringBuilder.AppendFormat`.
//!
//! The arguments arrive as `object`, so only those that carry their own type
//! (strings, `null`, modeled objects) render; a boxed number or `char` bails.
//! None of those types take a format string (`{0:X}`), so a spec is ignored,
//! as .NET does for a non-formattable argument.

use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::TypeSig;

use crate::emul::Emulator;
use crate::value::{Value, VmString};

use super::super::super::render::render_object;

/// Pops a `Format`-shaped call's arguments: an optional `IFormatProvider`, the
/// format string, then one to three `object`s or an `object[]`. Returns the
/// composed text, leaving any receiver on the stack.
pub(crate) fn pop_format_call(emu: &mut Emulator, callee: &MemberToken) -> Option<VmString> {
    callee.with_method_sig(|sig| {
        let params = &sig.params;
        let args = emu.pop_many(params.len());
        // An `IFormatProvider` first, then the format string. A `CompositeFormat`
        // (also a class) in the second position doesn't match.
        let first = match params.first()? {
            TypeSig::Class(_) if params.get(1) == Some(&TypeSig::STRING) => 1,
            p if *p == TypeSig::STRING => 0,
            _ => return None,
        };
        let Value::Str(format) = &args[first] else {
            // A null format string throws ArgumentNullException.
            return None;
        };
        let rest = &params[first + 1..];
        let values: Vec<Value> = match rest {
            [TypeSig::SzArray(elem)] if **elem == TypeSig::OBJECT => match &args[first + 1] {
                Value::Array(items) => items.borrow().to_vec(),
                _ => return None,
            },
            _ if (1..=3).contains(&rest.len()) && rest.iter().all(|p| *p == TypeSig::OBJECT) => {
                args[first + 1..].to_vec()
            }
            _ => return None,
        };
        composite(format.units(), &values)
    })?
}

/// Expands `{index[,alignment][:format]}` items and `{{`/`}}` escapes. `None`
/// where .NET throws `FormatException` or an argument doesn't render.
pub(crate) fn composite(text: &[u16], args: &[Value]) -> Option<VmString> {
    let mut out: Vec<u16> = Vec::new();
    let at = |i: usize| text.get(i).copied();
    let is = |unit: Option<u16>, c: u8| unit == Some(u16::from(c));
    let digit = |unit: Option<u16>| unit.filter(|u| (b'0'.into()..=b'9'.into()).contains(u));
    let mut i = 0;
    while let Some(unit) = at(i) {
        if unit == u16::from(b'}') {
            // A lone `}` is an error; `}}` is a literal brace.
            if !is(at(i + 1), b'}') {
                return None;
            }
            out.push(unit);
            i += 2;
            continue;
        }
        if unit != u16::from(b'{') {
            out.push(unit);
            i += 1;
            continue;
        }
        if is(at(i + 1), b'{') {
            out.push(unit);
            i += 2;
            continue;
        }
        i += 1;
        let mut arg = 0usize;
        digit(at(i))?;
        while let Some(d) = digit(at(i)) {
            arg = arg
                .checked_mul(10)?
                .checked_add(usize::from(d - u16::from(b'0')))?;
            i += 1;
        }
        let skip_spaces = |mut i: usize| {
            while is(at(i), b' ') {
                i += 1;
            }
            i
        };
        i = skip_spaces(i);
        let mut alignment: i64 = 0;
        if is(at(i), b',') {
            i = skip_spaces(i + 1);
            let negative = is(at(i), b'-');
            if negative {
                i += 1;
            }
            digit(at(i))?;
            while let Some(d) = digit(at(i)) {
                alignment = alignment
                    .checked_mul(10)?
                    .checked_add(i64::from(d - u16::from(b'0')))?;
                i += 1;
            }
            // .NET rejects an alignment of a million or more (FormatException).
            if alignment >= 1_000_000 {
                return None;
            }
            if negative {
                alignment = -alignment;
            }
            i = skip_spaces(i);
        }
        if is(at(i), b':') {
            // The format spec runs to the closing brace; no argument here
            // takes one.
            while !is(at(i), b'}') {
                if is(at(i), b'{') || at(i).is_none() {
                    return None;
                }
                i += 1;
            }
        }
        if !is(at(i), b'}') {
            return None;
        }
        i += 1;
        let rendered = render_object(args.get(arg)?)?;
        let rendered = rendered.units();
        let width = usize::try_from(alignment.unsigned_abs()).ok()?;
        let padding = vec![u16::from(b' '); width.saturating_sub(rendered.len())];
        if alignment > 0 {
            out.extend(&padding);
            out.extend(rendered);
        } else {
            out.extend(rendered);
            out.extend(&padding);
        }
    }
    Some(VmString::from_units(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Value {
        Value::Str(text.into())
    }

    fn format(text: &str, args: &[Value]) -> Option<VmString> {
        composite(VmString::from(text).units(), args)
    }

    #[test]
    fn items_alignment_and_escapes() {
        let args = [s("ab"), Value::Null];
        assert_eq!(format("{0}-{1}-{0}", &args), Some("ab--ab".into()));
        assert_eq!(format("[{0,4}]", &args), Some("[  ab]".into()));
        assert_eq!(format("[{0,-4}]", &args), Some("[ab  ]".into()));
        assert_eq!(format("{{{0}}}", &args), Some("{ab}".into()));
        assert_eq!(format("{0:X8}", &args), Some("ab".into()));
    }

    #[test]
    fn malformed_or_unrenderable_items_fail() {
        let args = [s("ab"), Value::I32(5)];
        assert_eq!(format("{2}", &args), None);
        assert_eq!(format("{0", &args), None);
        assert_eq!(format("a}b", &args), None);
        assert_eq!(format("{x}", &args), None);
        // A boxed int lost its type.
        assert_eq!(format("{1}", &args), None);
    }
}
