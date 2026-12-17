//! Spans over written C#: what each name, keyword and literal is and what
//! it refers to, for syntax highlighting and go-to-definition (like dnSpy's
//! reference spans). [`CSharpWriter::spanned`] records them;
//! [`Decompiled`] is the result.

use std::ops::Range;

use super::{CSharpOptions, CSharpWriter, WriteCSharp};
use crate::dotnet::il::MemberToken;

/// What a span of C# text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpanKind {
    /// A keyword, including type keywords (`int`) and `this`/`null`/`true`.
    Keyword,
    /// A type name.
    Type,
    /// A method name.
    Method,
    /// A field name.
    Field,
    /// A property name.
    Property,
    /// An event name.
    Event,
    /// A local variable.
    Local,
    /// A parameter.
    Param,
    /// A string or character literal.
    String,
    /// A numeric literal.
    Number,
    /// A comment.
    Comment,
    /// A `goto` label.
    Label,
}

/// What a span refers to.
#[derive(Debug, Clone, PartialEq)]
pub enum SpanTarget {
    /// A type, method or field (a property or event names its accessor).
    Member(MemberToken),
    /// An IL offset in the method being shown.
    Il(u32),
}

/// A classified range of the output.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    /// Byte range in [`Decompiled::text`].
    pub range: Range<usize>,
    /// What it is.
    pub kind: SpanKind,
    /// What it refers to, if anything.
    pub target: Option<SpanTarget>,
}

/// The text of a statement and the IL it was decompiled from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementMap {
    /// Byte range in [`Decompiled::text`].
    pub range: Range<usize>,
    /// IL byte offsets.
    pub il: Range<u32>,
}

/// C# text with its spans: a decompiled method, or anything written with
/// [`CSharpWriter::spanned`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Decompiled {
    /// The C#.
    pub text: String,
    /// Classified ranges, in order and not overlapping.
    pub spans: Vec<Span>,
    /// Where each statement came from in the IL (decompiled methods only).
    pub statements: Vec<StatementMap>,
}

/// What a [`CSharpWriter`] records besides text.
#[derive(Debug, Default)]
pub(super) struct Recorder {
    pub spans: Vec<Span>,
    pub statements: Vec<StatementMap>,
}

impl CSharpWriter<'_, String> {
    /// A writer into a new `String` that records [`Span`]s.
    pub fn spanned(options: CSharpOptions) -> Self {
        let mut w = Self::with_options(String::new(), options);
        w.recorder = Some(Recorder::default());
        w
    }

    /// The text and the recorded spans.
    pub fn finish(self) -> Decompiled {
        let recorder = self.recorder.unwrap_or_default();
        Decompiled {
            text: self.out,
            spans: recorder.spans,
            statements: recorder.statements,
        }
    }
}

/// Writes `value` with `options`, recording spans.
pub fn to_spanned<T: WriteCSharp + ?Sized>(value: &T, options: CSharpOptions) -> Decompiled {
    let mut w = CSharpWriter::spanned(options);
    let _ = value.write_csharp(&mut w);
    w.finish()
}
