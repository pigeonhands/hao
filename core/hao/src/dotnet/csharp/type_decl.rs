//! Type declarations and whole modules as C#.

use std::fmt::{self, Write};

use super::generics::{write_constraints, write_generic_params};
use super::members::accessor_methods;
use super::modifiers::{keywords, type_visibility, write_attributes, write_constant};
use super::type_names::strip_arity;
use super::writer::CSharpWriter;
use super::{SpanKind, WriteCSharp};
use crate::{
    dotnet::{
        entries::*, il::MemberToken, md::streams::tables_stream::TypeAttributes, signature::TypeSig,
    },
    Module,
};

impl WriteCSharp for TypeDef {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        let saved = std::mem::replace(
            &mut w.type_generics,
            self.generic_params
                .iter()
                .map(|g| g.get().name.clone())
                .collect(),
        );
        let result = write_type(w, self);
        w.type_generics = saved;
        result
    }
}

/// Writes a method, accessor bodies included when `options.bodies` is set.
fn write_member_method<W: Write>(
    w: &mut CSharpWriter<'_, W>,
    method: &Entry<Method>,
) -> fmt::Result {
    w.member = Some(MemberToken::Method(method.clone()));
    let result = method.write_csharp(w);
    w.member = None;
    result
}

fn write_type<W: Write>(w: &mut CSharpWriter<'_, W>, t: &TypeDef) -> fmt::Result {
    write_attributes(w, &t.custom_attributes)?;
    keywords(w, type_visibility(t.flags))?;
    let own = w.member.take();

    if t.is_delegate() {
        if let Some(invoke) = t.find_method("Invoke") {
            let invoke = invoke.get();
            keywords(w, "delegate")?;
            invoke.signature.ret.write_csharp(w)?;
            w.write_str(" ")?;
            w.member = own;
            w.decl_name(SpanKind::Type, strip_arity(&t.name))?;
            write_generic_params(w, &t.generic_params)?;
            w.write_str("(")?;
            w.separated(
                invoke.signature.params.iter().enumerate(),
                ", ",
                |w, (i, p)| {
                    p.write_csharp(w)?;
                    w.write_str(" ")?;
                    w.span(SpanKind::Param, None, &invoke.param_name(i))
                },
            )?;
            return w.write_str(");\n");
        }
    }

    // Delegates are handled above; the remaining kinds reuse TypeDef::kind and add
    // C# modifiers on top of its base keyword.
    let kind = match t.kind() {
        TypeKind::Enum => "enum",
        TypeKind::Interface => "interface",
        TypeKind::Delegate => "delegate",
        TypeKind::ValueType => {
            if t.custom_attributes
                .iter()
                .any(|a| a.type_name().ends_with("IsReadOnlyAttribute"))
            {
                "readonly struct"
            } else {
                "struct"
            }
        }
        TypeKind::Class => {
            if t.is_static() {
                "static class"
            } else if t.flags.contains(TypeAttributes::Abstract) {
                "abstract class"
            } else if t.flags.contains(TypeAttributes::Sealed) {
                "sealed class"
            } else {
                "class"
            }
        }
    };
    keywords(w, kind)?;
    w.member = own;
    w.decl_name(SpanKind::Type, strip_arity(&t.name))?;
    let inherited = t
        .declaring_type
        .upgrade()
        .map_or(0, |p| p.get().generic_params.len());
    let own_generics = t.generic_params.get(inherited..).unwrap_or_default();
    write_generic_params(w, own_generics)?;

    let mut bases: Vec<Base> = Vec::new();
    if t.is_enum() {
        if let Some(field) = t.enum_underlying_field() {
            let ty = field.get().signature.ty.clone();
            if ty != TypeSig::Primitive(crate::dotnet::signature::PrimitiveType::I4) {
                bases.push(Base::Sig(ty));
            }
        }
    } else if let Some(extends) = &t.extends {
        let implicit = [
            well_known::SystemType::Object,
            well_known::SystemType::ValueType,
        ]
        .into_iter()
        .any(|s| extends.is_system_type(s));
        if !implicit {
            bases.push(Base::Type(extends.clone()));
        }
    }
    bases.extend(t.interfaces.iter().map(|i| Base::Type(i.interface.clone())));
    if !bases.is_empty() {
        w.write_str(" : ")?;
        w.separated(bases, ", ", |w, b| match b {
            Base::Sig(s) => s.write_csharp(w),
            Base::Type(t) => t.write_csharp(w),
        })?;
    }
    write_constraints(w, own_generics)?;
    w.open_block()?;

    if t.is_enum() {
        for field in &t.fields {
            let entry = field.clone();
            let field = field.get();
            if !field.is_static() {
                continue;
            }
            w.member = Some(MemberToken::Field(entry));
            w.decl_name(SpanKind::Field, &field.name)?;
            if let Some(constant) = &field.constant {
                w.write_str(" = ")?;
                write_constant(w, constant)?;
            }
            w.write_str(",\n")?;
        }
        return w.close_block();
    }

    let event_names: Vec<String> = t.events.iter().map(|e| e.get().name.clone()).collect();
    for field in &t.fields {
        let name = &field.get().name;
        if name.contains('<') || event_names.contains(name) {
            continue;
        }
        w.member = Some(MemberToken::Field(field.clone()));
        field.write_csharp(w)?;
        w.member = None;
        w.newline()?;
    }
    for property in &t.properties {
        property.write_csharp(w)?;
        w.newline()?;
    }
    for event in &t.events {
        event.write_csharp(w)?;
        w.newline()?;
    }
    let accessors = accessor_methods(t);
    for method in &t.methods {
        if accessors.contains(method) && !w.options.bodies {
            continue;
        }
        if w.options.bodies && t.methods.first() != Some(method) {
            w.newline()?;
        }
        write_member_method(w, method)?;
    }
    for nested in &t.nested_types {
        if nested.get().name.starts_with('<') {
            continue;
        }
        w.newline()?;
        w.member = Some(MemberToken::TypeDef(nested.clone()));
        nested.write_csharp(w)?;
        w.member = None;
    }
    w.close_block()
}

enum Base {
    Sig(TypeSig),
    Type(TypeDefOrRef),
}

impl WriteCSharp for Module {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        let mut namespaces: Vec<(String, Vec<Entry<TypeDef>>)> = Vec::new();
        for ty in self.types.iter().skip(1) {
            if ty.get().name.starts_with('<') {
                continue;
            }
            let ns = ty.get().namespace.clone();
            match namespaces.iter_mut().find(|(n, _)| *n == ns) {
                Some((_, types)) => types.push(ty.clone()),
                None => namespaces.push((ns, vec![ty.clone()])),
            }
        }

        w.comment(&format!("// {}", self.name()))?;
        w.newline()?;
        for (ns, types) in namespaces {
            w.newline()?;
            if !ns.is_empty() {
                w.kw("namespace")?;
                write!(w, " {}", ns)?;
                w.open_block()?;
            }
            for (i, ty) in types.iter().enumerate() {
                if i > 0 {
                    w.newline()?;
                }
                w.member = Some(MemberToken::TypeDef(ty.clone()));
                ty.write_csharp(w)?;
                w.member = None;
            }
            if !ns.is_empty() {
                w.close_block()?;
            }
        }
        Ok(())
    }
}
