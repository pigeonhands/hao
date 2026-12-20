//! Stage 7: writes statements as C# through a [`CSharpWriter`], recording a
//! span for every keyword, name and literal and the IL range of each
//! statement.

use std::fmt::{self, Write};

use super::{
    ast::{CallKind, Case, Catch, Const, Expr, Stmt, StmtKind, UnOp},
    names::{Names, Var},
    types::{declaring_type, member_name, Types},
};
use crate::dotnet::{
    csharp::{identifiers::identifier, CSharpWriter, SpanKind, SpanTarget, WriteCSharp},
    entries::{Entry, TypeDef, TypeDefOrRef},
    il::MemberToken,
    signature::{PrimitiveType, TypeSig},
};

const ASSIGN: u8 = 1;
const TERNARY: u8 = 2;
const RELATIONAL: u8 = 10;
const UNARY: u8 = 14;
const PRIMARY: u8 = 16;

pub(crate) struct Emitter<'a, 'w, 'm, W: Write> {
    pub w: &'w mut CSharpWriter<'m, W>,
    pub names: &'a Names,
    pub types: &'a Types<'a>,
    /// The type the method is declared in; its members are written unqualified.
    pub this_type: Option<Entry<TypeDef>>,
}

/// `"a\n"` as a C# literal.
pub(crate) fn string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        escape(c, '"', &mut out);
    }
    out.push('"');
    out
}

fn escape(c: char, quote: char, out: &mut String) {
    match c {
        '\\' => out.push_str("\\\\"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\0' => out.push_str("\\0"),
        c if c == quote => {
            out.push('\\');
            out.push(c);
        }
        c if c.is_control() || is_invisible(c) => {
            let _ = write!(out, "\\u{:04x}", c as u32);
        }
        c => out.push(c),
    }
}

/// Characters a C# literal can't hold raw (line separators end the line) or
/// that don't show: zero-width and direction marks, the byte-order mark.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{2028}'
            | '\u{2029}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{feff}'
    )
}

/// A UTF-16 code unit as a C# `char` literal.
pub(crate) fn char_literal(c: u16) -> String {
    let mut s = String::from("'");
    match char::from_u32(c as u32) {
        Some(ch) => escape(ch, '\'', &mut s),
        None => {
            let _ = write!(s, "\\u{:04x}", c);
        }
    }
    s.push('\'');
    s
}

/// A `double` (or `float` when not `double`) as a C# literal.
pub(crate) fn float(v: f64, double: bool) -> (SpanKind, String) {
    let ty = if double { "double" } else { "float" };
    if v.is_nan() {
        return (SpanKind::Number, format!("{ty}.NaN"));
    }
    if v.is_infinite() {
        let which = if v > 0.0 {
            "PositiveInfinity"
        } else {
            "NegativeInfinity"
        };
        return (SpanKind::Number, format!("{ty}.{which}"));
    }
    let mut s = if double {
        format!("{v}")
    } else {
        format!("{}", v as f32)
    };
    if !s.contains(['.', 'e', 'E']) {
        s.push_str(".0");
    }
    if !double {
        s.push('f');
    }
    (SpanKind::Number, s)
}

fn precedence(e: &Expr) -> u8 {
    match e {
        Expr::Assign(..) | Expr::Compound(..) => ASSIGN,
        Expr::Ternary(..) => TERNARY,
        Expr::Binary(op, ..) => op.precedence(),
        Expr::As(..) => RELATIONAL,
        Expr::Unary(..) | Expr::Conv(..) | Expr::Cast(..) | Expr::Deref(..) | Expr::AddrOf(..) => {
            UNARY
        }
        Expr::IncDec { pre: true, .. } => UNARY,
        Expr::Const(Const::I4(v)) if *v < 0 => UNARY,
        Expr::Const(Const::I8(v)) if *v < 0 => UNARY,
        Expr::Const(Const::R4(v)) if v.is_sign_negative() && v.is_finite() => UNARY,
        Expr::Const(Const::R8(v)) if v.is_sign_negative() && v.is_finite() => UNARY,
        _ => PRIMARY,
    }
}

/// Whether `e` is written starting with `-`, which can't follow another
/// `-` without a space.
fn starts_with_minus(e: &Expr) -> bool {
    match e {
        Expr::Unary(UnOp::Neg, _)
        | Expr::IncDec {
            pre: true,
            inc: false,
            ..
        } => true,
        Expr::Const(c) => precedence(e) == UNARY && !matches!(c, Const::Str(_)),
        _ => false,
    }
}

/// Whether `e` is written starting with a sign or `&`/`*`, after which a
/// `(T)` reads as a parenthesized operand instead of a cast.
fn starts_with_operator(e: &Expr) -> bool {
    starts_with_minus(e)
        || matches!(
            e,
            Expr::AddrOf(_) | Expr::Deref(_) | Expr::IncDec { pre: true, .. }
        )
}

impl<W: Write> Emitter<'_, '_, '_, W> {
    fn text(&mut self, s: &str) -> fmt::Result {
        self.w.write_str(s)
    }

    fn kw(&mut self, s: &str) -> fmt::Result {
        self.w.kw(s)
    }

    fn member(&mut self, kind: SpanKind, token: &MemberToken, name: &str) -> fmt::Result {
        self.w.span(
            kind,
            Some(SpanTarget::Member(token.clone())),
            &identifier(name),
        )
    }

    fn is_this_type(&self, t: &TypeDefOrRef) -> bool {
        matches!((t, &self.this_type), (TypeDefOrRef::TypeDef(a), Some(b)) if a == b)
    }

    fn is_this(&self, e: &Expr) -> bool {
        !self.types.method.is_static() && *e == Expr::Arg(0)
    }

    fn ty(&mut self, t: &TypeDefOrRef) -> fmt::Result {
        t.write_csharp(self.w)
    }

    fn type_token(&mut self, token: &MemberToken) -> fmt::Result {
        match token.as_type() {
            Some(t) => self.ty(&t),
            None => self.text(&member_name(token)),
        }
    }

    fn sig(&mut self, s: &TypeSig) -> fmt::Result {
        s.write_csharp(self.w)
    }

    fn var(&mut self, v: Var) -> fmt::Result {
        let name = self.names.var(v).to_string();
        self.w.span(SpanKind::Local, None, &name)
    }

    fn args(&mut self, args: &[Expr]) -> fmt::Result {
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                self.text(", ")?;
            }
            if let Expr::AddrOf(inner) = a {
                self.kw("ref")?;
                self.text(" ")?;
                self.expr(inner, UNARY)?;
            } else {
                self.expr(a, ASSIGN)?;
            }
        }
        Ok(())
    }

    /// Whether a local or parameter is called `name`.
    fn is_variable_name(&self, name: &str) -> bool {
        let name = identifier(name);
        self.names.vars.values().any(|v| *v == name) || self.names.args.values().any(|v| *v == name)
    }

    /// `target.` or `Type.` before a member, or nothing for this type's
    /// members and `this`.
    fn qualifier(
        &mut self,
        target: Option<&Expr>,
        member: &MemberToken,
        name: &str,
    ) -> fmt::Result {
        match target {
            Some(t) if self.is_this(t) => {
                if self.is_variable_name(name) {
                    self.kw("this")?;
                    self.text(".")?;
                }
                Ok(())
            }
            Some(t) => {
                self.expr(t, PRIMARY)?;
                self.text(".")
            }
            None => match declaring_type(member) {
                // A variable of the same name hides this type's static member.
                Some(t) if !self.is_this_type(&t) || self.is_variable_name(name) => {
                    self.ty(&t)?;
                    self.text(".")
                }
                _ => Ok(()),
            },
        }
    }

    fn method_name(&mut self, method: &MemberToken) -> fmt::Result {
        let name = member_name(method);
        self.member(SpanKind::Method, method, &name)?;
        if let MemberToken::MethodSpec(spec) = method {
            let args = spec.get().instantiation.clone();
            self.text("<")?;
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    self.text(", ")?;
                }
                self.sig(a)?;
            }
            self.text(">")?;
        }
        Ok(())
    }

    fn constant(&mut self, c: &Const) -> fmt::Result {
        let (kind, text) = match c {
            Const::I4(v) => (SpanKind::Number, v.to_string()),
            Const::I8(v) => (SpanKind::Number, format!("{v}L")),
            Const::R4(v) => float(*v as f64, false),
            Const::R8(v) => float(*v, true),
            Const::Str(s) => (SpanKind::String, string_literal(s)),
            Const::Null => (SpanKind::Keyword, "null".into()),
            Const::Bool(b) => (SpanKind::Keyword, b.to_string()),
            Const::Char(c) => (SpanKind::String, char_literal(*c)),
        };
        self.w.span(kind, None, &text)
    }

    pub fn expr(&mut self, e: &Expr, min: u8) -> fmt::Result {
        let own = precedence(e);
        let parens = own < min;
        if parens {
            self.text("(")?;
        }
        self.expr_inner(e)?;
        if parens {
            self.text(")")?;
        }
        Ok(())
    }

    fn expr_inner(&mut self, e: &Expr) -> fmt::Result {
        match e {
            Expr::Arg(i) => {
                if self.is_this(e) {
                    return self.kw("this");
                }
                let name = self
                    .names
                    .args
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| format!("arg{i}"));
                self.w.span(SpanKind::Param, None, &name)
            }
            Expr::Local(_) | Expr::Temp(_) | Expr::Exception => match Var::of(e) {
                Some(v) => self.var(v),
                None => Ok(()),
            },
            Expr::Const(c) => self.constant(c),
            Expr::Unsigned(v, p) => {
                let suffix = if *p == PrimitiveType::U8 { "uL" } else { "u" };
                self.w.span(SpanKind::Number, None, &format!("{v}{suffix}"))
            }
            Expr::Unary(op, a) => {
                self.text(match op {
                    UnOp::Neg => "-",
                    UnOp::BitNot => "~",
                    UnOp::Not => "!",
                })?;
                let min = if *op == UnOp::Neg && starts_with_minus(a) {
                    PRIMARY
                } else {
                    UNARY
                };
                self.expr(a, min)
            }
            Expr::Binary(op, a, b) => {
                let p = op.precedence();
                self.expr(a, p)?;
                self.text(&format!(" {} ", op.token()))?;
                self.expr(b, p + 1)
            }
            Expr::Conv(p, a) => {
                self.text("(")?;
                self.kw(p.keyword())?;
                self.text(")")?;
                self.expr(a, UNARY)
            }
            Expr::Cast(t, a) => {
                self.text("(")?;
                self.type_token(t)?;
                self.text(")")?;
                let min = if starts_with_operator(a) {
                    PRIMARY
                } else {
                    UNARY
                };
                self.expr(a, min)
            }
            Expr::As(t, a) => {
                self.expr(a, RELATIONAL + 1)?;
                self.text(" ")?;
                self.kw("as")?;
                self.text(" ")?;
                self.type_token(t)
            }
            Expr::Call {
                kind,
                method,
                this,
                args,
            } => self.call(*kind, method, this.as_deref(), args),
            Expr::Field { field, target } => {
                let name = member_name(field);
                self.qualifier(target.as_deref(), field, &name)?;
                self.member(SpanKind::Field, field, &name)
            }
            Expr::Property {
                accessor,
                name,
                target,
                args,
            } => {
                if name == "Item" && !args.is_empty() {
                    match target {
                        Some(t) => self.expr(t, PRIMARY)?,
                        None => self.kw("this")?,
                    }
                    self.w.span(
                        SpanKind::Property,
                        Some(SpanTarget::Member(accessor.clone())),
                        "[",
                    )?;
                    self.args(args)?;
                    return self.text("]");
                }
                self.qualifier(target.as_deref(), accessor, name)?;
                self.member(SpanKind::Property, accessor, name)?;
                if !args.is_empty() {
                    self.text("[")?;
                    self.args(args)?;
                    self.text("]")?;
                }
                Ok(())
            }
            Expr::Event {
                accessor,
                name,
                target,
            } => {
                self.qualifier(target.as_deref(), accessor, name)?;
                self.member(SpanKind::Event, accessor, name)
            }
            Expr::Elem(a, i) => {
                self.expr(a, PRIMARY)?;
                self.text("[")?;
                self.expr(i, ASSIGN)?;
                self.text("]")
            }
            Expr::Len(a) => {
                self.expr(a, PRIMARY)?;
                self.text(".")?;
                self.w.span(SpanKind::Property, None, "Length")
            }
            Expr::NewArr(t, n) => {
                self.kw("new")?;
                self.text(" ")?;
                self.type_token(t)?;
                self.text("[")?;
                self.expr(n, ASSIGN)?;
                self.text("]")
            }
            Expr::ArrayInit(t, items) => {
                self.kw("new")?;
                self.text(" ")?;
                self.type_token(t)?;
                self.text("[] { ")?;
                self.args(items)?;
                self.text(" }")
            }
            Expr::AddrOf(a) => {
                self.text("&")?;
                self.expr(a, UNARY)
            }
            Expr::Deref(a) => {
                self.text("*")?;
                self.expr(a, UNARY)
            }
            Expr::Token(t) => {
                if t.as_type().is_some() {
                    self.kw("typeof")?;
                    self.text("(")?;
                    self.type_token(t)?;
                } else {
                    self.w.span(SpanKind::Method, None, "__ldtoken")?;
                    self.text("(")?;
                    let name = member_name(t);
                    let kind = if t.method_sig().is_some() {
                        SpanKind::Method
                    } else {
                        SpanKind::Field
                    };
                    self.member(kind, t, &name)?;
                }
                self.text(")")
            }
            Expr::SizeOf(t) => {
                self.kw("sizeof")?;
                self.text("(")?;
                self.type_token(t)?;
                self.text(")")
            }
            Expr::Default(t) => {
                self.kw("default")?;
                self.text("(")?;
                self.type_token(t)?;
                self.text(")")
            }
            Expr::FnPtr(m) => {
                self.text("&")?;
                self.method_name(m)
            }
            Expr::Delegate {
                ctor,
                target,
                method,
            } => {
                self.kw("new")?;
                self.text(" ")?;
                if let Some(t) = declaring_type(ctor) {
                    self.ty(&t)?;
                }
                self.text("(")?;
                let name = member_name(method);
                match target {
                    Some(t) if !self.is_this(t) => {
                        self.expr(t, PRIMARY)?;
                        self.text(".")?;
                    }
                    Some(_) => {}
                    None => self.qualifier(None, method, &name)?,
                }
                self.method_name(method)?;
                self.text(")")
            }
            Expr::Ternary(c, a, b) => {
                self.expr(c, TERNARY + 1)?;
                self.text(" ? ")?;
                self.expr(a, TERNARY)?;
                self.text(" : ")?;
                self.expr(b, TERNARY)
            }
            Expr::Assign(a, b) => {
                self.expr(a, PRIMARY)?;
                self.text(" = ")?;
                self.expr(b, ASSIGN)
            }
            Expr::Compound(op, a, b) => {
                self.expr(a, PRIMARY)?;
                self.text(&format!(" {}= ", op.token()))?;
                self.expr(b, ASSIGN)
            }
            Expr::IncDec { pre, inc, target } => {
                let op = if *inc { "++" } else { "--" };
                if *pre {
                    self.text(op)?;
                    self.expr(target, UNARY)
                } else {
                    self.expr(target, PRIMARY)?;
                    self.text(op)
                }
            }
            Expr::Unknown(name, args) => {
                self.w.span(SpanKind::Method, None, &format!("__{name}"))?;
                self.text("(")?;
                self.args(args)?;
                self.text(")")
            }
        }
    }

    fn call(
        &mut self,
        kind: CallKind,
        method: &MemberToken,
        this: Option<&Expr>,
        args: &[Expr],
    ) -> fmt::Result {
        let name = member_name(method);
        if kind == CallKind::New {
            self.kw("new")?;
            self.text(" ")?;
            match declaring_type(method) {
                Some(t) => self.ty(&t)?,
                None => self.text("object")?,
            }
            self.text("(")?;
            self.args(args)?;
            return self.text(")");
        }
        match this {
            Some(t) if self.is_this(t) => {
                let parent = declaring_type(method);
                let other_type = parent.as_ref().is_some_and(|p| !self.is_this_type(p));
                if name == ".ctor" {
                    self.kw(if other_type { "base" } else { "this" })?;
                    self.text("(")?;
                    self.args(args)?;
                    return self.text(")");
                }
                if kind == CallKind::Call && other_type {
                    self.kw("base")?;
                    self.text(".")?;
                }
            }
            Some(t) => {
                self.expr(t, PRIMARY)?;
                self.text(".")?;
            }
            None => self.qualifier(None, method, &name)?,
        }
        self.method_name(method)?;
        self.text("(")?;
        self.args(args)?;
        self.text(")")
    }

    /// The declared type of a variable, `var` when unknown.
    fn decl_type(&mut self, var: &Expr) -> fmt::Result {
        match self.types.of(var) {
            Some(t) => {
                let t = match t {
                    TypeSig::Pinned(inner) => *inner,
                    t => t,
                };
                self.sig(&t)
            }
            None => self.kw("var"),
        }
    }

    fn block(&mut self, stmts: &[Stmt]) -> fmt::Result {
        self.w.open_block()?;
        self.stmts(stmts)?;
        self.w.close_block()
    }

    /// A block more of the statement follows (`} else`, `} catch`).
    fn block_then(&mut self, stmts: &[Stmt]) -> fmt::Result {
        self.w.open_block()?;
        self.stmts(stmts)?;
        self.w.close_block_then()
    }

    pub fn stmts(&mut self, stmts: &[Stmt]) -> fmt::Result {
        for s in stmts {
            self.stmt(s)?;
        }
        Ok(())
    }

    /// A statement without its `;`, for `for (init; ...)`.
    fn simple(&mut self, s: &Stmt) -> fmt::Result {
        match &s.kind {
            StmtKind::Expr(e) => self.expr(e, ASSIGN - 1),
            StmtKind::Decl(var, init) => {
                self.decl_type(var)?;
                self.text(" ")?;
                self.expr(var, PRIMARY)?;
                if let Some(init) = init {
                    self.text(" = ")?;
                    self.expr(init, ASSIGN)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn stmt(&mut self, s: &Stmt) -> fmt::Result {
        let start = self.w.position();
        match &s.kind {
            StmtKind::Expr(_) | StmtKind::Decl(..) => {
                self.simple(s)?;
                self.text(";")?;
            }
            StmtKind::Return(e) => {
                self.kw("return")?;
                if let Some(e) = e {
                    self.text(" ")?;
                    self.expr(e, ASSIGN)?;
                }
                self.text(";")?;
            }
            StmtKind::Throw(e) => {
                self.kw("throw")?;
                if let Some(e) = e {
                    self.text(" ")?;
                    self.expr(e, ASSIGN)?;
                }
                self.text(";")?;
            }
            StmtKind::Goto(offset) => {
                self.kw("goto")?;
                self.text(" ")?;
                self.w.span(
                    SpanKind::Label,
                    Some(SpanTarget::Il(*offset)),
                    &format!("IL_{offset:04x}"),
                )?;
                self.text(";")?;
            }
            StmtKind::Label(offset) => {
                self.w.dedent();
                self.w.span(
                    SpanKind::Label,
                    Some(SpanTarget::Il(*offset)),
                    &format!("IL_{offset:04x}"),
                )?;
                self.text(":")?;
                self.w.indent();
            }
            StmtKind::Break => {
                self.kw("break")?;
                self.text(";")?;
            }
            StmtKind::Continue => {
                self.kw("continue")?;
                self.text(";")?;
            }
            StmtKind::Comment(c) => {
                self.w.comment(&format!("// {c}"))?;
            }
            StmtKind::If(..) => return self.if_chain(s, start),
            StmtKind::While(c, body) => {
                self.kw("while")?;
                self.text(" (")?;
                self.expr(c, 0)?;
                self.text(")")?;
                self.record(start, s);
                return self.block(body);
            }
            StmtKind::DoWhile(body, c) => {
                self.kw("do")?;
                self.block_then(body)?;
                self.kw("while")?;
                self.text(" (")?;
                self.expr(c, 0)?;
                self.text(");")?;
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                self.kw("for")?;
                self.text(" (")?;
                if let Some(init) = init {
                    self.simple(init)?;
                }
                self.text("; ")?;
                self.expr(cond, 0)?;
                self.text("; ")?;
                if let Some(step) = step {
                    self.expr(step, 0)?;
                }
                self.text(")")?;
                self.record(start, s);
                return self.block(body);
            }
            StmtKind::Foreach {
                var,
                collection,
                body,
            } => {
                self.kw("foreach")?;
                self.text(" (")?;
                self.decl_type(var)?;
                self.text(" ")?;
                self.expr(var, PRIMARY)?;
                self.text(" ")?;
                self.kw("in")?;
                self.text(" ")?;
                self.expr(collection, ASSIGN)?;
                self.text(")")?;
                self.record(start, s);
                return self.block(body);
            }
            StmtKind::Switch(value, cases) => {
                self.kw("switch")?;
                self.text(" (")?;
                self.expr(value, 0)?;
                self.text(")")?;
                self.record(start, s);
                return self.switch(value, cases);
            }
            StmtKind::Try {
                body,
                catches,
                finally,
                fault,
            } => {
                self.kw("try")?;
                if catches.is_empty() && finally.is_none() && fault.is_none() {
                    self.block(body)?;
                } else {
                    self.block_then(body)?;
                }
                for (i, c) in catches.iter().enumerate() {
                    let more = i + 1 < catches.len() || finally.is_some() || fault.is_some();
                    self.catch(c, more)?;
                }
                if let Some(f) = finally {
                    self.kw("finally")?;
                    if fault.is_some() {
                        self.block_then(f)?;
                    } else {
                        self.block(f)?;
                    }
                }
                if let Some(f) = fault {
                    self.kw("fault")?;
                    self.block(f)?;
                }
                return Ok(());
            }
            StmtKind::Using(resource, body) => {
                self.kw("using")?;
                self.text(" (")?;
                let inline = match resource {
                    Expr::Assign(var, _) => {
                        Var::of(var).is_some_and(|v| self.names.declared_inline.contains(&v))
                    }
                    _ => false,
                };
                if let (true, Expr::Assign(var, init)) = (inline, resource) {
                    self.decl_type(var)?;
                    self.text(" ")?;
                    self.expr(var, PRIMARY)?;
                    self.text(" = ")?;
                    self.expr(init, ASSIGN)?;
                } else {
                    self.expr(resource, 0)?;
                }
                self.text(")")?;
                self.record(start, s);
                return self.block(body);
            }
        }
        self.record(start, s);
        self.w.newline()
    }

    fn record(&mut self, start: usize, s: &Stmt) {
        if let Some(il) = &s.il {
            let end = self.w.position();
            self.w.statement(start..end, il.clone());
        }
    }

    fn if_chain(&mut self, s: &Stmt, start: usize) -> fmt::Result {
        let StmtKind::If(c, then, els) = &s.kind else {
            return Ok(());
        };
        self.kw("if")?;
        self.text(" (")?;
        self.expr(c, 0)?;
        self.text(")")?;
        self.record(start, s);
        if els.is_empty() {
            return self.block(then);
        }
        self.block_then(then)?;
        self.kw("else")?;
        if let [inner @ Stmt {
            kind: StmtKind::If(..),
            ..
        }] = els.as_slice()
        {
            self.text(" ")?;
            let start = self.w.position();
            return self.if_chain(inner, start);
        }
        self.block(els)
    }

    fn switch(&mut self, value: &Expr, cases: &[Case]) -> fmt::Result {
        let char_valued = self
            .types
            .of(value)
            .is_some_and(|t| *t.unmodified() == TypeSig::CHAR);
        self.w.open_block()?;
        for case in cases {
            for label in &case.labels {
                match label {
                    Some(v) => {
                        self.kw("case")?;
                        self.text(" ")?;
                        match (char_valued, char::from_u32(*v as u32)) {
                            (true, Some(_)) => self.constant(&Const::Char(*v as u16))?,
                            _ => self.w.span(SpanKind::Number, None, &v.to_string())?,
                        }
                        self.text(":\n")?;
                    }
                    None => {
                        self.kw("default")?;
                        self.text(":\n")?;
                    }
                }
            }
            self.w.indent();
            self.stmts(&case.body)?;
            self.w.dedent();
        }
        self.w.close_block()
    }

    /// A `catch` clause; `more` when another clause follows it.
    fn catch(&mut self, c: &Catch, more: bool) -> fmt::Result {
        self.kw("catch")?;
        if c.ty.is_some() || c.var.is_some() {
            self.text(" (")?;
            match &c.ty {
                Some(t) => self.type_token(t)?,
                None => self.kw("object")?,
            }
            if let Some(v) = &c.var {
                self.text(" ")?;
                self.expr(v, PRIMARY)?;
            }
            self.text(")")?;
        }
        if let Some(f) = &c.filter {
            self.text(" ")?;
            self.kw("when")?;
            self.text(" (")?;
            self.expr(f, 0)?;
            self.text(")")?;
        } else if !c.filter_body.is_empty() {
            self.text(" ")?;
            self.kw("when")?;
            self.text(" (")?;
            self.w.comment("/* filter */")?;
            self.text(")")?;
            self.w.open_block()?;
            self.w.comment("// filter:")?;
            self.w.newline()?;
            self.stmts(&c.filter_body)?;
            self.w.comment("// handler:")?;
            self.w.newline()?;
            self.stmts(&c.body)?;
            return if more {
                self.w.close_block_then()
            } else {
                self.w.close_block()
            };
        }
        if more {
            self.block_then(&c.body)
        } else {
            self.block(&c.body)
        }
    }
}
