//! Members as C#: fields, methods, properties and events.

use std::fmt::{self, Write};

use super::generics::{write_constraints, write_generic_params};
use super::modifiers::{keywords, member_visibility, write_attributes, write_constant};
use super::type_names::strip_arity;
use super::writer::CSharpWriter;
use super::{decompile, identifiers, SpanKind, SpanTarget, WriteCSharp};
use crate::dotnet::{
    entries::*,
    il::MemberToken,
    md::streams::tables_stream::{FieldFlags, MethodFlags, ParamFlags},
    signature::TypeSig,
};

impl WriteCSharp for Field {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        write_attributes(w, &self.custom_attributes)?;
        keywords(w, member_visibility(self.flags.bits()))?;
        if self.flags.contains(FieldFlags::Literal) {
            keywords(w, "const")?;
        } else {
            if self.is_static() {
                keywords(w, "static")?;
            }
            if self.flags.contains(FieldFlags::InitOnly) {
                keywords(w, "readonly")?;
            }
        }
        self.signature.ty.write_csharp(w)?;
        w.write_str(" ")?;
        w.decl_name(SpanKind::Field, &identifiers::identifier(&self.name))?;
        if let Some(constant) = &self.constant {
            w.write_str(" = ")?;
            write_constant(w, constant)?;
        }
        w.write_str(";")
    }
}

impl WriteCSharp for Method {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        w.method_generics = self
            .generic_params
            .iter()
            .map(|g| g.get().name.clone())
            .collect();
        let result = write_method(w, self, None);
        w.method_generics.clear();
        result
    }
}

/// Writes a method's declaration, then its body as `options` ask; `body`
/// is an already decompiled body to use.
pub(super) fn write_method<W: Write>(
    w: &mut CSharpWriter<'_, W>,
    m: &Method,
    body: Option<&decompile::Body>,
) -> fmt::Result {
    let declaring = m.declaring_type.upgrade();
    let in_interface = declaring.as_ref().is_some_and(|t| t.get().is_interface());
    write_attributes(w, &m.custom_attributes)?;

    if m.is_cctor() {
        keywords(w, "static")?;
    } else if !in_interface {
        keywords(w, member_visibility(m.flags.bits()))?;
        if m.is_static() {
            keywords(w, "static")?;
        }
        if m.impl_map.is_some() || m.flags.contains(MethodFlags::PinvokeImpl) {
            keywords(w, "extern")?;
        }
        let virt = m.flags.contains(MethodFlags::Virtual);
        let new_slot = m.flags.contains(MethodFlags::NewSlot);
        let is_final = m.flags.contains(MethodFlags::Final);
        if m.flags.contains(MethodFlags::Abstract) {
            keywords(
                w,
                if new_slot {
                    "abstract"
                } else {
                    "abstract override"
                },
            )?;
        } else if virt && !new_slot {
            keywords(
                w,
                if is_final {
                    "sealed override"
                } else {
                    "override"
                },
            )?;
        } else if virt && !is_final {
            keywords(w, "virtual")?;
        }
    }

    if m.is_ctor() || m.is_cctor() {
        let name = declaring.map(|t| t.get().name.clone()).unwrap_or_default();
        w.decl_name(SpanKind::Method, strip_arity(&name))?;
    } else {
        m.signature.ret.write_csharp(w)?;
        w.write_str(" ")?;
        w.decl_name(SpanKind::Method, &identifiers::identifier(&m.name))?;
        write_generic_params(w, &m.generic_params)?;
    }
    w.member = None;

    w.write_str("(")?;
    let param_names = identifiers::param_names(m);
    w.separated(m.signature.params.iter().enumerate(), ", ", |w, (i, ty)| {
        let flags = m
            .param(i as u16 + 1)
            .map(|p| p.get().flags)
            .unwrap_or_default();
        match ty {
            TypeSig::ByRef(inner) => {
                keywords(
                    w,
                    if flags.contains(ParamFlags::Out) {
                        "out"
                    } else if flags.contains(ParamFlags::In) {
                        "in"
                    } else {
                        "ref"
                    },
                )?;
                inner.write_csharp(w)?;
            }
            ty => ty.write_csharp(w)?,
        }
        w.write_str(" ")?;
        w.span(SpanKind::Param, None, &param_names[i])
    })?;
    if !m.signature.varargs.is_empty() {
        w.write_str(", ")?;
        w.kw("__arglist")?;
    }
    w.write_str(")")?;
    write_constraints(w, &m.generic_params)?;

    match (&m.body, body) {
        (Some(_), Some(body)) => decompile::write_body(w, m, body),
        (Some(_), None) if w.options.bodies => match decompile::decompile_body(m) {
            Ok(body) => decompile::write_body(w, m, &body),
            Err(e) => {
                w.open_block()?;
                w.comment(&format!("/* could not decompile: {e} */"))?;
                w.newline()?;
                if let (Some(body), true) = (&m.body, w.options.il_bodies) {
                    body.write_csharp(w)?;
                }
                w.close_block()
            }
        },
        (Some(body), _) if w.options.il_bodies => {
            w.open_block()?;
            body.write_csharp(w)?;
            w.close_block()
        }
        _ => w.write_str(";\n"),
    }
}

impl WriteCSharp for Property {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        write_attributes(w, &self.custom_attributes)?;
        let accessor = self.getter.as_ref().or(self.setter.as_ref());
        if let Some(accessor) = accessor {
            let accessor = accessor.get();
            let in_interface = accessor
                .declaring_type
                .upgrade()
                .is_some_and(|t| t.get().is_interface());
            if !in_interface {
                keywords(w, member_visibility(accessor.flags.bits()))?;
            }
            if accessor.is_static() {
                keywords(w, "static")?;
            }
        }
        self.signature.ty.write_csharp(w)?;
        w.write_str(" ")?;
        let target = self
            .getter
            .as_ref()
            .or(self.setter.as_ref())
            .map(|m| SpanTarget::Member(MemberToken::Method(m.clone())));
        if self.signature.params.is_empty() {
            w.span(
                SpanKind::Property,
                target,
                &identifiers::identifier(&self.name),
            )?;
            w.write_str(" {")?;
        } else {
            w.span(SpanKind::Keyword, target, "this")?;
            w.write_str("[")?;
            w.separated(&self.signature.params, ", ", |w, p| p.write_csharp(w))?;
            w.write_str("] {")?;
        }
        if self.getter.is_some() {
            w.write_str(" ")?;
            w.kw("get")?;
            w.write_str(";")?;
        }
        if self.setter.is_some() {
            w.write_str(" ")?;
            w.kw("set")?;
            w.write_str(";")?;
        }
        w.write_str(" }")
    }
}

impl WriteCSharp for Event {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        write_attributes(w, &self.custom_attributes)?;
        if let Some(add) = &self.add {
            let add = add.get();
            keywords(w, member_visibility(add.flags.bits()))?;
            if add.is_static() {
                keywords(w, "static")?;
            }
        }
        keywords(w, "event")?;
        if let Some(ty) = &self.event_type {
            ty.write_csharp(w)?;
        }
        w.write_str(" ")?;
        let target = self
            .add
            .as_ref()
            .map(|m| SpanTarget::Member(MemberToken::Method(m.clone())));
        w.span(SpanKind::Event, target, &self.name)?;
        w.write_str(";")
    }
}

pub(super) fn accessor_methods(t: &TypeDef) -> Vec<Entry<Method>> {
    let mut out = Vec::new();
    for p in &t.properties {
        let p = p.get();
        out.extend(p.getter.clone());
        out.extend(p.setter.clone());
        out.extend(p.other_methods.iter().cloned());
    }
    for e in &t.events {
        let e = e.get();
        out.extend(e.add.clone());
        out.extend(e.remove.clone());
        out.extend(e.fire.clone());
        out.extend(e.other_methods.iter().cloned());
    }
    out
}
