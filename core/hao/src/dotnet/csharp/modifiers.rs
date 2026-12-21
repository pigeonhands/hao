//! Declaration modifiers: visibility and other keywords, custom attributes and
//! constant values.

use std::fmt::{self, Write};

use super::writer::CSharpWriter;
use super::{decompile, SpanKind};
use crate::dotnet::{entries::*, md::streams::tables_stream::TypeAttributes};

pub(super) fn type_visibility(flags: TypeAttributes) -> &'static str {
    match flags & TypeAttributes::VisibilityMask {
        TypeAttributes::Public | TypeAttributes::NestedPublic => "public",
        TypeAttributes::NestedPrivate => "private",
        TypeAttributes::NestedFamily => "protected",
        TypeAttributes::NestedFamANDAssem => "private protected",
        TypeAttributes::NestedFamORAssem => "protected internal",
        _ => "internal",
    }
}

pub(super) fn member_visibility(access: u16) -> &'static str {
    match access & 0x7 {
        0x1 => "private",
        0x2 => "private protected",
        0x3 => "internal",
        0x4 => "protected",
        0x5 => "protected internal",
        0x6 => "public",
        _ => "private",
    }
}

pub(super) fn write_attributes<W: Write>(
    w: &mut CSharpWriter<'_, W>,
    attributes: &[CustomAttribute],
) -> fmt::Result {
    for attribute in attributes {
        let name = attribute.type_name();
        let short = name.rsplit(['.', '/']).next().unwrap_or(&name);
        let short = short.strip_suffix("Attribute").unwrap_or(short);
        if matches!(
            short,
            "CompilerGenerated"
                | "Nullable"
                | "NullableContext"
                | "IsReadOnly"
                | "DebuggerBrowsable"
        ) {
            continue;
        }
        w.write_str("[")?;
        w.span(SpanKind::Type, None, short)?;
        // Render the applied arguments when the module is known (needed to decode
        // the value blob) and they decode to something with arguments. A
        // parameterless attribute, a module-less write, or an undecodable blob
        // (e.g. a value referencing an unloaded assembly) falls back to the bare
        // name.
        if let Some(value) = w
            .module
            .and_then(|m| attribute.decode(m).ok())
            .filter(|v| !v.fixed.is_empty() || !v.named.is_empty())
        {
            w.write_str("(")?;
            let mut first = true;
            for arg in &value.fixed {
                if !std::mem::take(&mut first) {
                    w.write_str(", ")?;
                }
                write_attr_value(w, arg)?;
            }
            for named in &value.named {
                if !std::mem::take(&mut first) {
                    w.write_str(", ")?;
                }
                w.write_str(&named.name)?;
                w.write_str(" = ")?;
                write_attr_value(w, &named.value)?;
            }
            w.write_str(")")?;
        }
        w.write_str("]\n")?;
    }
    Ok(())
}

/// Writes a decoded custom-attribute argument as a C# literal, reusing the span
/// kinds of [`write_constant`]. Enum values render as their underlying integer
/// (not `EnumType.Member`), and a `typeof` argument as `typeof(ShortName)`.
fn write_attr_value<W: Write>(w: &mut CSharpWriter<'_, W>, value: &CAValue) -> fmt::Result {
    let (kind, text) = match value {
        CAValue::Bool(b) => (SpanKind::Keyword, b.to_string()),
        CAValue::Char(c) => (SpanKind::String, decompile::char_literal(*c)),
        CAValue::I1(v) => (SpanKind::Number, v.to_string()),
        CAValue::U1(v) => (SpanKind::Number, v.to_string()),
        CAValue::I2(v) => (SpanKind::Number, v.to_string()),
        CAValue::U2(v) => (SpanKind::Number, v.to_string()),
        CAValue::I4(v) => (SpanKind::Number, v.to_string()),
        CAValue::U4(v) => (SpanKind::Number, v.to_string()),
        CAValue::I8(v) => (SpanKind::Number, v.to_string()),
        CAValue::U8(v) => (SpanKind::Number, v.to_string()),
        CAValue::R4(v) => decompile::float_literal(*v as f64, false),
        CAValue::R8(v) => decompile::float_literal(*v, true),
        CAValue::String(Some(s)) => (SpanKind::String, decompile::string_literal(s)),
        CAValue::String(None) | CAValue::Type(None) => (SpanKind::Keyword, "null".into()),
        CAValue::Type(Some(name)) => {
            w.write_str("typeof(")?;
            w.span(SpanKind::Type, None, short_type_name(name))?;
            return w.write_str(")");
        }
        CAValue::Enum { value, .. } => (
            SpanKind::Number,
            value.as_i64().unwrap_or_default().to_string(),
        ),
        CAValue::Boxed(inner) => return write_attr_value(w, inner),
        CAValue::Array { values: None, .. } => (SpanKind::Keyword, "null".into()),
        CAValue::Array {
            values: Some(items),
            ..
        } => {
            w.write_str("new[] { ")?;
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    w.write_str(", ")?;
                }
                write_attr_value(w, item)?;
            }
            return w.write_str(" }");
        }
    };
    w.span(kind, None, &text)
}

/// The short C# name from a serialized attribute type name such as
/// `Ns.Outer+Inner, Assembly, Version=...`: drops the assembly qualification and
/// any namespace/nesting prefix.
fn short_type_name(serialized: &str) -> &str {
    let no_assembly = serialized.split(',').next().unwrap_or(serialized).trim();
    no_assembly
        .rsplit(['.', '+', '/'])
        .next()
        .unwrap_or(no_assembly)
}

pub(super) fn write_constant<W: Write>(
    w: &mut CSharpWriter<'_, W>,
    constant: &Constant,
) -> fmt::Result {
    let (kind, text) = match constant.decode() {
        Some(ConstantValue::String(s)) => (SpanKind::String, decompile::string_literal(&s)),
        Some(ConstantValue::Bool(b)) => (SpanKind::Keyword, b.to_string()),
        Some(ConstantValue::Char(c)) => (SpanKind::String, decompile::char_literal(c)),
        Some(ConstantValue::R4(v)) => decompile::float_literal(v as f64, false),
        Some(ConstantValue::R8(v)) => decompile::float_literal(v, true),
        Some(ConstantValue::U8(v)) => (SpanKind::Number, format!("{v}")),
        Some(ConstantValue::Null) => (SpanKind::Keyword, "null".into()),
        Some(other) => (
            SpanKind::Number,
            other.as_i64().unwrap_or_default().to_string(),
        ),
        None => (SpanKind::Number, "0".into()),
    };
    w.span(kind, None, &text)
}

/// Writes space-separated keywords, each followed by a space.
pub(super) fn keywords<W: Write>(w: &mut CSharpWriter<'_, W>, words: &str) -> fmt::Result {
    for word in words.split(' ').filter(|s| !s.is_empty()) {
        w.kw(word)?;
        w.write_str(" ")?;
    }
    Ok(())
}
