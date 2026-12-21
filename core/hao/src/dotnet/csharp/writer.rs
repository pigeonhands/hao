//! [`CSharpWriter`]: the output sink with its indentation, generic-name scope
//! and span recording.

use std::fmt::{self, Write};

use super::spans::Recorder;
use super::type_names::{keyword_alias, strip_arity};
use super::{identifiers, CSharpOptions, Span, SpanKind, SpanTarget, StatementMap, WriteCSharp};
use crate::{dotnet::il::MemberToken, Module};

/// Writes C# to any [`fmt::Write`] (a `String`, a `Formatter`), keeping track of
/// indentation and the generic parameter names in scope.
///
/// Usually reached through [`WriteCSharp::to_csharp`] or
/// [`Module::to_csharp`]; use it directly to write several items into one
/// output or to set [`CSharpOptions`].
pub struct CSharpWriter<'a, W: Write> {
    pub(super) out: W,
    pub(super) indent: usize,
    at_line_start: bool,
    /// What to include.
    pub options: CSharpOptions,
    pub(super) type_generics: Vec<String>,
    pub(super) method_generics: Vec<String>,
    /// Bytes written so far.
    pos: usize,
    pub(super) recorder: Option<Recorder>,
    /// The entry being written, for the target of its declared name.
    pub(super) member: Option<MemberToken>,
    /// The module being written, when known, so custom-attribute arguments can
    /// be decoded (which needs the module to resolve enum/type references) and
    /// rendered as `[Attr(1, 2)]`. `None` for a standalone write such as
    /// [`TypeDef::to_csharp_with`]; then attributes render as the bare name.
    pub(super) module: Option<&'a Module>,
    /// How many TypeSpecs deep the type being written is, so a TypeSpec that
    /// names itself stops instead of recursing forever.
    pub(super) type_spec_depth: usize,
}

/// How many TypeSpecs naming TypeSpecs a type name follows before writing a
/// placeholder.
pub(super) const MAX_TYPE_SPEC_DEPTH: usize = 16;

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

    pub(super) fn separated<T>(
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

    pub(super) fn generic_name(&self, method: bool, index: u32) -> String {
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

    pub(super) fn type_name(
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
    pub(super) fn decl_name(&mut self, kind: SpanKind, name: &str) -> fmt::Result {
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

pub(super) trait ToCSharpWith {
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
