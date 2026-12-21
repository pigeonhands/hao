//! Type names and signatures as C#: keyword aliases, nested generic types,
//! [`TypeDefOrRef`], [`TypeSig`] and [`MethodSig`].

use std::fmt::{self, Write};

use super::writer::{CSharpWriter, MAX_TYPE_SPEC_DEPTH};
use super::{SpanKind, WriteCSharp};
use crate::dotnet::{
    entries::*,
    il::MemberToken,
    signature::{MethodSig, TypeSig},
};

/// A nested generic type's enclosing types, outermost first, each with the
/// number of type arguments it adds (from its `` `N `` suffix); `None` when
/// it isn't nested or the counts don't add up to `arg_count`.
fn nested_generic_chain(ty: &TypeDefOrRef, arg_count: usize) -> Option<Vec<(TypeDefOrRef, usize)>> {
    let mut chain = vec![ty.clone()];
    loop {
        let outer = match chain.last()? {
            TypeDefOrRef::TypeDef(t) => t.get().declaring_type.upgrade().map(TypeDefOrRef::TypeDef),
            TypeDefOrRef::TypeRef(t) => match &t.get().scope {
                Some(ResolutionScope::TypeRef(outer)) => Some(TypeDefOrRef::TypeRef(outer.clone())),
                _ => None,
            },
            TypeDefOrRef::TypeSpec(_) => None,
        };
        // Malformed metadata can make nesting cycle.
        match outer {
            Some(outer) if chain.len() < 64 => chain.push(outer),
            _ => break,
        }
    }
    if chain.len() < 2 {
        return None;
    }
    chain.reverse();
    let arity = |t: &TypeDefOrRef| {
        t.name()
            .rsplit_once('`')
            .and_then(|(_, n)| n.parse::<usize>().ok())
            .unwrap_or(0)
    };
    let chain: Vec<(TypeDefOrRef, usize)> = chain
        .into_iter()
        .map(|t| {
            let n = arity(&t);
            (t, n)
        })
        .collect();
    (chain.iter().map(|(_, n)| n).sum::<usize>() == arg_count).then_some(chain)
}

pub(super) fn strip_arity(name: &str) -> &str {
    name.split_once('`').map_or(name, |(n, _)| n)
}

pub(super) fn keyword_alias(namespace: &str, name: &str) -> Option<&'static str> {
    if namespace != "System" {
        return None;
    }
    Some(match name {
        "Void" => "void",
        "Boolean" => "bool",
        "Char" => "char",
        "SByte" => "sbyte",
        "Byte" => "byte",
        "Int16" => "short",
        "UInt16" => "ushort",
        "Int32" => "int",
        "UInt32" => "uint",
        "Int64" => "long",
        "UInt64" => "ulong",
        "Single" => "float",
        "Double" => "double",
        "Decimal" => "decimal",
        "String" => "string",
        "Object" => "object",
        "IntPtr" => "nint",
        "UIntPtr" => "nuint",
        _ => return None,
    })
}

impl WriteCSharp for TypeDefOrRef {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        match self {
            Self::TypeDef(t) => {
                let target = MemberToken::TypeDef(t.clone());
                let t = t.get();
                w.type_name(&t.namespace, &t.name, Some(target))
            }
            Self::TypeRef(t) => {
                let target = MemberToken::TypeRef(t.clone());
                let t = t.get();
                w.type_name(&t.namespace, &t.name, Some(target))
            }
            Self::TypeSpec(_) if w.type_spec_depth >= MAX_TYPE_SPEC_DEPTH => {
                w.write_str("/* recursive type */ object")
            }
            Self::TypeSpec(t) => {
                w.type_spec_depth += 1;
                let result = t.get().signature.write_csharp(w);
                w.type_spec_depth -= 1;
                result
            }
        }
    }
}

impl WriteCSharp for TypeSig {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        match self {
            Self::Primitive(p) => w.kw(p.keyword()),
            Self::ValueType(t) | Self::Class(t) => t.write_csharp(w),
            Self::Ptr(t) => {
                t.write_csharp(w)?;
                w.write_str("*")
            }
            Self::ByRef(t) => {
                w.kw("ref")?;
                w.write_str(" ")?;
                t.write_csharp(w)
            }
            Self::Pinned(t) => t.write_csharp(w),
            Self::Modified { ty, .. } => ty.write_csharp(w),
            Self::SzArray(t) => {
                t.write_csharp(w)?;
                w.write_str("[]")
            }
            Self::Array { element, shape } => {
                element.write_csharp(w)?;
                write!(w, "[{}]", ",".repeat(shape.rank.saturating_sub(1) as usize))
            }
            Self::GenericInst { generic, args } => {
                if generic
                    .type_def_or_ref()
                    .is_some_and(|t| t.full_name_is(("System", "Nullable`1")))
                    && args.len() == 1
                {
                    args[0].write_csharp(w)?;
                    return w.write_str("?");
                }
                if let Some(chain) = generic
                    .type_def_or_ref()
                    .and_then(|t| nested_generic_chain(t, args.len()))
                {
                    // `Outer<A>.Inner<B>`: each level takes its own arguments.
                    let mut rest = args.as_slice();
                    for (i, (level, arity)) in chain.iter().enumerate() {
                        if i > 0 {
                            w.write_str(".")?;
                        }
                        level.write_csharp(w)?;
                        let (own, after) = rest.split_at(*arity);
                        if !own.is_empty() {
                            w.write_str("<")?;
                            w.separated(own, ", ", |w, a| a.write_csharp(w))?;
                            w.write_str(">")?;
                        }
                        rest = after;
                    }
                    return Ok(());
                }
                generic.write_csharp(w)?;
                w.write_str("<")?;
                w.separated(args, ", ", |w, a| a.write_csharp(w))?;
                w.write_str(">")
            }
            Self::Var(i) => {
                let name = w.generic_name(false, *i);
                w.span(SpanKind::Type, None, &name)
            }
            Self::MVar(i) => {
                let name = w.generic_name(true, *i);
                w.span(SpanKind::Type, None, &name)
            }
            Self::FnPtr(sig) => {
                w.kw("delegate")?;
                w.write_str("*<")?;
                for p in &sig.params {
                    p.write_csharp(w)?;
                    w.write_str(", ")?;
                }
                sig.ret.write_csharp(w)?;
                w.write_str(">")
            }
        }
    }
}

impl WriteCSharp for MethodSig {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        self.ret.write_csharp(w)?;
        w.write_str(" (")?;
        w.separated(&self.params, ", ", |w, p| p.write_csharp(w))?;
        if !self.varargs.is_empty() {
            w.write_str(", __arglist")?;
        }
        w.write_str(")")
    }
}
