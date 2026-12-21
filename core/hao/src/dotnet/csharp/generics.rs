//! Generic parameter lists and their `where` constraints.

use std::fmt::{self, Write};

use super::writer::CSharpWriter;
use super::{SpanKind, WriteCSharp};
use crate::dotnet::{entries::*, md::streams::tables_stream::GenericParamFlags};

pub(super) fn write_generic_params<W: Write>(
    w: &mut CSharpWriter<'_, W>,
    params: &[Entry<GenericParam>],
) -> fmt::Result {
    if params.is_empty() {
        return Ok(());
    }
    w.write_str("<")?;
    w.separated(params, ", ", |w, p| {
        let p = p.get();
        let variance = p.flags & GenericParamFlags::VarianceMask;
        if variance == GenericParamFlags::Covariant {
            w.kw("out")?;
            w.write_str(" ")?;
        } else if variance == GenericParamFlags::Contravariant {
            w.kw("in")?;
            w.write_str(" ")?;
        }
        w.span(SpanKind::Type, None, &p.name)
    })?;
    w.write_str(">")
}

pub(super) fn write_constraints<W: Write>(
    w: &mut CSharpWriter<'_, W>,
    params: &[Entry<GenericParam>],
) -> fmt::Result {
    for p in params {
        let p = p.get();
        let value_type = p
            .flags
            .contains(GenericParamFlags::NotNullableValueTypeConstraint);
        let mut parts: Vec<Constraint> = Vec::new();
        if value_type {
            parts.push(Constraint::Keyword("struct"));
        } else if p.flags.contains(GenericParamFlags::ReferenceTypeConstraint) {
            parts.push(Constraint::Keyword("class"));
        }
        for c in &p.constraints {
            if c.constraint
                .is_system_type(well_known::SystemType::ValueType)
            {
                continue;
            }
            parts.push(Constraint::Type(&c.constraint));
        }
        if p.flags
            .contains(GenericParamFlags::DefaultConstructorConstraint)
            && !value_type
        {
            parts.push(Constraint::New);
        }
        if parts.is_empty() {
            continue;
        }
        w.write_str(" ")?;
        w.kw("where")?;
        w.write_str(" ")?;
        w.span(SpanKind::Type, None, &p.name)?;
        w.write_str(" : ")?;
        w.separated(parts, ", ", |w, part| match part {
            Constraint::Keyword(k) => w.kw(k),
            Constraint::Type(t) => t.write_csharp(w),
            Constraint::New => {
                w.kw("new")?;
                w.write_str("()")
            }
        })?;
    }
    Ok(())
}

enum Constraint<'a> {
    Keyword(&'static str),
    Type(&'a TypeDefOrRef),
    New,
}
