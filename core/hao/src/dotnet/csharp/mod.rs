//! Writes entries as C#-like source. Only declarations are produced; method
//! bodies can optionally be listed as IL comments.
//!
//! Anything implementing [`WriteCSharp`] (types, members, signatures, a whole
//! [`Module`]) has [`to_csharp`](WriteCSharp::to_csharp) and a
//! [`csharp`](WriteCSharp::csharp) `Display` adapter:
//!
//! ```
//! use hao::dotnet::csharp::WriteCSharp;
//! use hao::prelude::{well_known::SystemType, *};
//!
//! let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
//! let object = module.corlib_type(SystemType::Object).unwrap();
//! let ty = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Point", Some(object)));
//! ty.add_field(Field::new(FieldFlags::Public, "X", FieldSig { ty: TypeSig::INT32 }));
//!
//! assert_eq!(TypeSig::sz_array(TypeSig::INT32).to_csharp(), "int[]");
//! println!("{}", ty.csharp());
//! assert!(module.to_csharp().contains("public int X;"));
//! ```
//!
//! For a loaded assembly, [`Module::to_csharp_with`] with
//! [`CSharpOptions::bodies`] decompiles every method body to pseudo-C#
//! (see [`Method::decompile`](crate::dotnet::entries::Method::decompile)),
//! and [`CSharpOptions::il_bodies`] lists their IL instead.
//! [`CSharpWriter::spanned`] also records what each name and keyword is, for
//! highlighting and navigation.

mod decompile;
mod identifiers;
mod il;
mod spans;

pub use decompile::DecompileError;
pub use spans::{to_spanned, Decompiled, Span, SpanKind, SpanTarget, StatementMap};

use spans::Recorder;

use std::fmt::{self, Write};

use crate::{
    dotnet::{
        entries::*,
        il::MemberToken,
        md::streams::tables_stream::{
            FieldFlags, GenericParamFlags, MethodFlags, ParamFlags, TypeAttributes,
        },
        signature::{MethodSig, TypeSig},
    },
    Module,
};

/// What [`CSharpWriter`] includes. The default is short type names and no
/// method bodies.
#[derive(Debug, Clone, Default)]
pub struct CSharpOptions {
    /// Write type names with their namespace.
    pub full_names: bool,
    /// List method bodies as IL comments.
    pub il_bodies: bool,
    /// Decompile method bodies to pseudo-C# (off by default: only
    /// declarations, or IL with [`il_bodies`](Self::il_bodies)). A body that
    /// can't be decompiled is written as a comment saying why, followed by its
    /// IL when `il_bodies` is also set.
    pub bodies: bool,
    /// Opening braces at the end of the line (`if (x) {`) and closing ones
    /// joined to what follows (`} else {`), rather than each on its own line.
    pub compact: bool,
}

/// Writes C# to any [`fmt::Write`] (a `String`, a `Formatter`), keeping track of
/// indentation and the generic parameter names in scope.
///
/// Usually reached through [`WriteCSharp::to_csharp`] or
/// [`Module::to_csharp`]; use it directly to write several items into one
/// output or to set [`CSharpOptions`].
pub struct CSharpWriter<'a, W: Write> {
    out: W,
    indent: usize,
    at_line_start: bool,
    /// What to include.
    pub options: CSharpOptions,
    type_generics: Vec<String>,
    method_generics: Vec<String>,
    /// Bytes written so far.
    pos: usize,
    recorder: Option<Recorder>,
    /// The entry being written, for the target of its declared name.
    member: Option<MemberToken>,
    /// The module being written, when known, so custom-attribute arguments can
    /// be decoded (which needs the module to resolve enum/type references) and
    /// rendered as `[Attr(1, 2)]`. `None` for a standalone write such as
    /// [`TypeDef::to_csharp_with`]; then attributes render as the bare name.
    module: Option<&'a Module>,
    /// How many TypeSpecs deep the type being written is, so a TypeSpec that
    /// names itself stops instead of recursing forever.
    type_spec_depth: usize,
}

/// How many TypeSpecs naming TypeSpecs a type name follows before writing a
/// placeholder.
const MAX_TYPE_SPEC_DEPTH: usize = 16;

impl<'a, W: Write> CSharpWriter<'a, W> {
    /// Writes to `out` with default options.
    pub fn new(out: W) -> Self {
        Self::with_options(out, CSharpOptions::default())
    }

    /// Writes to `out` with `options`.
    pub fn with_options(out: W, options: CSharpOptions) -> Self {
        Self {
            out,
            indent: 0,
            at_line_start: true,
            options,
            type_generics: Vec::new(),
            method_generics: Vec::new(),
            pos: 0,
            recorder: None,
            member: None,
            module: None,
            type_spec_depth: 0,
        }
    }

    /// Records `module` as the one being written, so custom-attribute arguments
    /// can be decoded and rendered (`[Attr(1, 2)]`). Set by [`Module::to_csharp`]
    /// and [`Module::to_csharp_with`]; a write not rooted at a module leaves it
    /// unset, and attributes then render as the bare name.
    pub fn with_module(mut self, module: &'a Module) -> Self {
        self.module = Some(module);
        self
    }

    /// Returns the output, e.g. the finished `String`.
    pub fn into_inner(self) -> W {
        self.out
    }

    /// Indents the following lines one more level (four spaces).
    pub fn indent(&mut self) {
        self.indent += 1;
    }

    /// Undoes one [`indent`](Self::indent).
    pub fn dedent(&mut self) {
        self.indent = self.indent.saturating_sub(1);
    }

    /// Ends the current line.
    pub fn newline(&mut self) -> fmt::Result {
        self.write_str("\n")
    }

    /// Starts a `{ }` block (on a new line, or at the end of this one when
    /// [`compact`](CSharpOptions::compact)) and indents.
    pub fn open_block(&mut self) -> fmt::Result {
        self.write_str(if self.options.compact {
            " {\n"
        } else {
            "\n{\n"
        })?;
        self.indent();
        Ok(())
    }

    /// Dedents and closes the block opened by [`open_block`](Self::open_block).
    pub fn close_block(&mut self) -> fmt::Result {
        self.dedent();
        self.write_str("}\n")
    }

    /// Closes a block that more of the statement follows (`else`, `catch`,
    /// `finally`, a `do`'s `while`): on the same line when
    /// [`compact`](CSharpOptions::compact) (`} else`), else on the next.
    pub fn close_block_then(&mut self) -> fmt::Result {
        self.dedent();
        self.write_str(if self.options.compact { "} " } else { "}\n" })
    }

    /// Writes `value` as C#.
    pub fn write<T: WriteCSharp + ?Sized>(&mut self, value: &T) -> fmt::Result {
        value.write_csharp(self)
    }

    /// Writes any indentation due at the start of a line, so a span starts
    /// at its text.
    fn flush_indent(&mut self) -> fmt::Result {
        if self.at_line_start {
            for _ in 0..self.indent {
                self.out.write_str("    ")?;
                self.pos += 4;
            }
            self.at_line_start = false;
        }
        Ok(())
    }

    /// Writes what `f` writes as one span of `kind`.
    pub(crate) fn span_with(
        &mut self,
        kind: SpanKind,
        target: Option<SpanTarget>,
        f: impl FnOnce(&mut Self) -> fmt::Result,
    ) -> fmt::Result {
        if self.recorder.is_none() {
            return f(self);
        }
        self.flush_indent()?;
        let start = self.pos;
        let before = self.recorder.as_ref().map_or(0, |r| r.spans.len());
        f(self)?;
        let end = self.pos;
        if let Some(r) = &mut self.recorder {
            // Keep the innermost spans when they nest.
            if r.spans.len() == before && end > start {
                r.spans.push(Span {
                    range: start..end,
                    kind,
                    target,
                });
            }
        }
        Ok(())
    }

    /// Writes `text` as one span.
    pub(crate) fn span(
        &mut self,
        kind: SpanKind,
        target: Option<SpanTarget>,
        text: &str,
    ) -> fmt::Result {
        self.span_with(kind, target, |w| w.write_str(text))
    }

    /// Writes a keyword.
    pub(crate) fn kw(&mut self, text: &str) -> fmt::Result {
        self.span(SpanKind::Keyword, None, text)
    }

    /// Writes a comment.
    pub(crate) fn comment(&mut self, text: &str) -> fmt::Result {
        self.span(SpanKind::Comment, None, text)
    }

    /// The position the next text starts at.
    pub(crate) fn position(&mut self) -> usize {
        let _ = self.flush_indent();
        self.pos
    }

    /// Records that `range` of the output came from `il`.
    pub(crate) fn statement(&mut self, range: std::ops::Range<usize>, il: std::ops::Range<u32>) {
        if let Some(r) = &mut self.recorder {
            r.statements.push(StatementMap { range, il });
        }
    }

    fn separated<T>(
        &mut self,
        items: impl IntoIterator<Item = T>,
        separator: &str,
        mut f: impl FnMut(&mut Self, T) -> fmt::Result,
    ) -> fmt::Result {
        for (i, item) in items.into_iter().enumerate() {
            if i > 0 {
                self.write_str(separator)?;
            }
            f(self, item)?;
        }
        Ok(())
    }

    fn generic_name(&self, method: bool, index: u32) -> String {
        let names = if method {
            &self.method_generics
        } else {
            &self.type_generics
        };
        names
            .get(index as usize)
            .cloned()
            .unwrap_or_else(|| format!("{}{}", if method { "M" } else { "T" }, index))
    }

    fn type_name(
        &mut self,
        namespace: &str,
        name: &str,
        target: Option<MemberToken>,
    ) -> fmt::Result {
        if let Some(alias) = keyword_alias(namespace, name) {
            return self.kw(alias);
        }
        let target = target.map(SpanTarget::Member);
        self.span_with(SpanKind::Type, target, |w| {
            if w.options.full_names && !namespace.is_empty() {
                write!(w, "{}.", namespace)?;
            }
            w.write_str(&identifiers::identifier(strip_arity(name)))
        })
    }

    /// Writes a declared name, targeting the entry being written.
    fn decl_name(&mut self, kind: SpanKind, name: &str) -> fmt::Result {
        let target = self.member.take().map(SpanTarget::Member);
        self.span(kind, target, name)
    }
}

impl<'a, W: Write> Write for CSharpWriter<'a, W> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for (i, line) in s.split('\n').enumerate() {
            if i > 0 {
                self.out.write_char('\n')?;
                self.pos += 1;
                self.at_line_start = true;
            }
            if !line.is_empty() {
                self.flush_indent()?;
                self.out.write_str(line)?;
                self.pos += line.len();
            }
        }
        Ok(())
    }
}

/// Something that can be written as C#: types, methods, fields, properties,
/// events, signatures, method bodies (as IL comments) and whole modules.
///
/// Implemented for the entries themselves and for [`Entry`] handles to them.
pub trait WriteCSharp {
    /// Writes `self` to `w`, using its options and generic context.
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result;

    /// `self` as C#, with default options.
    fn to_csharp(&self) -> String {
        let mut w = CSharpWriter::new(String::new());
        let _ = self.write_csharp(&mut w);
        w.into_inner()
    }

    /// A [`Display`](fmt::Display) adapter.
    fn csharp(&self) -> CSharp<'_, Self> {
        CSharp(self)
    }
}

/// Displays a value as C#; returned by [`WriteCSharp::csharp`].
pub struct CSharp<'a, T: ?Sized>(&'a T);

impl<T: WriteCSharp + ?Sized> fmt::Display for CSharp<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.write_csharp(&mut CSharpWriter::new(f))
    }
}

impl<T: WriteCSharp> WriteCSharp for Entry<T> {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        self.get().write_csharp(w)
    }
}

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

fn strip_arity(name: &str) -> &str {
    name.split_once('`').map_or(name, |(n, _)| n)
}

fn keyword_alias(namespace: &str, name: &str) -> Option<&'static str> {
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

fn type_visibility(flags: TypeAttributes) -> &'static str {
    match flags & TypeAttributes::VisibilityMask {
        TypeAttributes::Public | TypeAttributes::NestedPublic => "public",
        TypeAttributes::NestedPrivate => "private",
        TypeAttributes::NestedFamily => "protected",
        TypeAttributes::NestedFamANDAssem => "private protected",
        TypeAttributes::NestedFamORAssem => "protected internal",
        _ => "internal",
    }
}

fn member_visibility(access: u16) -> &'static str {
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

fn write_attributes<W: Write>(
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

fn write_constant<W: Write>(w: &mut CSharpWriter<'_, W>, constant: &Constant) -> fmt::Result {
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

fn write_generic_params<W: Write>(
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

fn write_constraints<W: Write>(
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

trait ToCSharpWith {
    fn to_csharp_with<W: Write>(&self, w: &CSharpWriter<'_, W>) -> String;
}

impl<T: WriteCSharp> ToCSharpWith for T {
    /// Writes into a new string using the generic context of `w`.
    fn to_csharp_with<W: Write>(&self, w: &CSharpWriter<'_, W>) -> String {
        let mut inner = CSharpWriter::with_options(String::new(), w.options.clone());
        inner.type_generics = w.type_generics.clone();
        inner.method_generics = w.method_generics.clone();
        let _ = self.write_csharp(&mut inner);
        inner.into_inner()
    }
}

/// Writes space-separated keywords, each followed by a space.
fn keywords<W: Write>(w: &mut CSharpWriter<'_, W>, words: &str) -> fmt::Result {
    for word in words.split(' ').filter(|s| !s.is_empty()) {
        w.kw(word)?;
        w.write_str(" ")?;
    }
    Ok(())
}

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
fn write_method<W: Write>(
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

fn accessor_methods(t: &TypeDef) -> Vec<Entry<Method>> {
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

impl Module {
    /// Every type in the module as C#, grouped by namespace.
    pub fn to_csharp(&self) -> String {
        self.to_csharp_with(CSharpOptions::default())
    }

    /// [`to_csharp`](Self::to_csharp) with `options`, e.g. to include IL or
    /// decompiled bodies.
    pub fn to_csharp_with(&self, options: CSharpOptions) -> String {
        // Carry the module into the writer so custom-attribute arguments decode
        // and render (`[Attr(1, 2)]`).
        let mut w = CSharpWriter::with_options(String::new(), options).with_module(self);
        let _ = self.write_csharp(&mut w);
        w.into_inner()
    }
}

impl TypeDef {
    /// The type as C# with `options`, e.g. with decompiled method bodies.
    pub fn to_csharp_with(&self, options: CSharpOptions) -> String {
        let mut w = CSharpWriter::with_options(String::new(), options);
        let _ = self.write_csharp(&mut w);
        w.into_inner()
    }
}
