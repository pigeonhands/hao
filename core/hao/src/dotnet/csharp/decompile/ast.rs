//! The decompiler's intermediate form: C#-shaped expressions and statements
//! that the stages build, rewrite and finally print.

use std::{collections::HashMap, hash::Hash, ops::Range};

use crate::dotnet::{il::MemberToken, signature::PrimitiveType};

/// How deeply expressions may nest. The stages walk trees recursively;
/// past this a body is refused instead of overflowing the stack (a 2 MB
/// thread in a debug build overflows near 750).
pub(crate) const MAX_EXPRESSION_NESTING: usize = 400;

/// How deeply statements may nest (`if` in `if`, `try` in `try`). Each
/// level costs the structurer more stack than an expression level: a 2 MB
/// debug thread overflows near 550.
pub(crate) const MAX_STATEMENT_NESTING: usize = 320;

/// The error for a tree nested deeper than `limit`.
pub(crate) fn too_deep(what: &str, limit: usize) -> String {
    format!("{what} nesting is deeper than {limit}")
}

// The literal type now lives in `il` as public API; the decompiler reuses it.
pub(crate) use crate::dotnet::il::Const;

/// A binary operator, including comparisons and the short-circuit forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// `<`, `<=`, `>`, `>=` on floating-point operands: false when either is
    /// NaN, so the negation isn't the opposite comparison.
    FloatLt,
    FloatLe,
    FloatGt,
    FloatGe,
    AndAlso,
    OrElse,
}

impl BinOp {
    /// The C# token.
    pub fn token(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
            Self::And => "&",
            Self::Or => "|",
            Self::Xor => "^",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt | Self::FloatLt => "<",
            Self::Le | Self::FloatLe => "<=",
            Self::Gt | Self::FloatGt => ">",
            Self::Ge | Self::FloatGe => ">=",
            Self::AndAlso => "&&",
            Self::OrElse => "||",
        }
    }

    /// Binding strength: higher binds tighter.
    pub fn precedence(self) -> u8 {
        match self {
            Self::Mul | Self::Div | Self::Rem => 13,
            Self::Add | Self::Sub => 12,
            Self::Shl | Self::Shr => 11,
            Self::Lt
            | Self::Le
            | Self::Gt
            | Self::Ge
            | Self::FloatLt
            | Self::FloatLe
            | Self::FloatGt
            | Self::FloatGe => 10,
            Self::Eq | Self::Ne => 9,
            Self::And => 8,
            Self::Xor => 7,
            Self::Or => 6,
            Self::AndAlso => 5,
            Self::OrElse => 4,
        }
    }

    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            Self::Eq
                | Self::Ne
                | Self::Lt
                | Self::Le
                | Self::Gt
                | Self::Ge
                | Self::FloatLt
                | Self::FloatLe
                | Self::FloatGt
                | Self::FloatGe
        )
    }

    /// The floating-point form of a relational comparison.
    pub fn on_floats(self) -> Self {
        match self {
            Self::Lt => Self::FloatLt,
            Self::Le => Self::FloatLe,
            Self::Gt => Self::FloatGt,
            Self::Ge => Self::FloatGe,
            other => other,
        }
    }

    /// The comparison that is true exactly when this one is false.
    pub fn inverse(self) -> Option<Self> {
        Some(match self {
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
            Self::Lt => Self::Ge,
            Self::Le => Self::Gt,
            Self::Gt => Self::Le,
            Self::Ge => Self::Lt,
            Self::Add
            | Self::Sub
            | Self::Mul
            | Self::Div
            | Self::Rem
            | Self::And
            | Self::Or
            | Self::Xor
            | Self::Shl
            | Self::Shr
            | Self::FloatLt
            | Self::FloatLe
            | Self::FloatGt
            | Self::FloatGe
            | Self::AndAlso
            | Self::OrElse => return None,
        })
    }
}

/// A unary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnOp {
    Neg,
    BitNot,
    Not,
}

/// How a method is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallKind {
    /// `call`: static, non-virtual or `base.` calls.
    Call,
    /// `callvirt`.
    Virt,
    /// `newobj`.
    New,
}

/// An expression.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    /// An argument by IL index (0 is `this` in instance methods).
    Arg(u16),
    /// A local by IL index.
    Local(u16),
    /// A stack temporary.
    Temp(u32),
    /// The exception a handler starts with.
    Exception,
    Const(Const),
    /// An unsigned literal of type `uint` or `ulong`, which [`Const`] can't
    /// hold: `4294967295u`.
    Unsigned(u64, PrimitiveType),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    /// A numeric conversion, `(int)x`.
    Conv(PrimitiveType, Box<Expr>),
    /// `(T)x` from `castclass` or `unbox.any`.
    Cast(MemberToken, Box<Expr>),
    /// `x as T` from `isinst`.
    As(MemberToken, Box<Expr>),
    /// A call; `this` is `None` for static calls and `newobj`.
    Call {
        kind: CallKind,
        method: MemberToken,
        this: Option<Box<Expr>>,
        args: Vec<Expr>,
    },
    /// A field; `target` is `None` for static fields.
    Field {
        field: MemberToken,
        target: Option<Box<Expr>>,
    },
    /// A property get (or indexer when `args` is not empty), from `get_X` or `set_X`.
    Property {
        accessor: MemberToken,
        name: String,
        target: Option<Box<Expr>>,
        args: Vec<Expr>,
    },
    /// An event, as the left side of `+=`/`-=`.
    Event {
        accessor: MemberToken,
        name: String,
        target: Option<Box<Expr>>,
    },
    /// `a[i]`.
    Elem(Box<Expr>, Box<Expr>),
    /// `a.Length`.
    Len(Box<Expr>),
    /// `new T[n]`.
    NewArr(MemberToken, Box<Expr>),
    /// `new T[] { ... }`.
    ArrayInit(MemberToken, Vec<Expr>),
    /// `&x` / `ref x`.
    AddrOf(Box<Expr>),
    /// `*p`.
    Deref(Box<Expr>),
    /// `typeof(T)` (or a field/method handle).
    Token(MemberToken),
    SizeOf(MemberToken),
    /// `default(T)`.
    Default(MemberToken),
    /// A method pointer, from `ldftn`.
    FnPtr(MemberToken),
    /// `new D(target.Method)`.
    Delegate {
        ctor: MemberToken,
        target: Option<Box<Expr>>,
        method: MemberToken,
    },
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Assign(Box<Expr>, Box<Expr>),
    /// `a op= b`.
    Compound(BinOp, Box<Expr>, Box<Expr>),
    /// `x++`, `--x`, ...
    IncDec {
        pre: bool,
        inc: bool,
        target: Box<Expr>,
    },
    /// Something with no C# form, written as `__name(args)`.
    Unknown(&'static str, Vec<Expr>),
}

impl Expr {
    pub fn i4(v: i32) -> Self {
        Self::Const(Const::I4(v))
    }

    pub fn binary(op: BinOp, a: Expr, b: Expr) -> Self {
        Self::Binary(op, Box::new(a), Box::new(b))
    }

    pub fn assign(target: Expr, value: Expr) -> Self {
        Self::Assign(Box::new(target), Box::new(value))
    }

    /// The logical negation, pushed through comparisons and `&&`/`||`.
    pub fn not(self) -> Self {
        match self {
            Self::Unary(UnOp::Not, e) => *e,
            Self::Binary(op, a, b) if op.inverse().is_some() => {
                Self::Binary(op.inverse().unwrap(), a, b)
            }
            Self::Binary(BinOp::AndAlso, a, b) => Self::binary(BinOp::OrElse, a.not(), b.not()),
            Self::Binary(BinOp::OrElse, a, b) => Self::binary(BinOp::AndAlso, a.not(), b.not()),
            Self::Const(Const::Bool(b)) => Self::Const(Const::Bool(!b)),
            e => Self::Unary(UnOp::Not, Box::new(e)),
        }
    }

    /// Calls `f` on every direct child expression.
    pub fn children<'a>(&'a self, f: &mut impl FnMut(&'a Expr)) {
        match self {
            Self::Arg(_)
            | Self::Local(_)
            | Self::Temp(_)
            | Self::Exception
            | Self::Const(_)
            | Self::Unsigned(..)
            | Self::Token(_)
            | Self::SizeOf(_)
            | Self::Default(_)
            | Self::FnPtr(_) => {}
            Self::Unary(_, e)
            | Self::Conv(_, e)
            | Self::Cast(_, e)
            | Self::As(_, e)
            | Self::Len(e)
            | Self::NewArr(_, e)
            | Self::AddrOf(e)
            | Self::Deref(e)
            | Self::IncDec { target: e, .. } => f(e),
            Self::Binary(_, a, b)
            | Self::Elem(a, b)
            | Self::Assign(a, b)
            | Self::Compound(_, a, b) => {
                f(a);
                f(b);
            }
            Self::Call { this, args, .. } => {
                if let Some(t) = this {
                    f(t);
                }
                args.iter().for_each(f);
            }
            Self::Field { target, .. } | Self::Event { target, .. } => {
                if let Some(t) = target {
                    f(t);
                }
            }
            Self::Property { target, args, .. } => {
                if let Some(t) = target {
                    f(t);
                }
                args.iter().for_each(f);
            }
            Self::Delegate { target, .. } => {
                if let Some(t) = target {
                    f(t);
                }
            }
            Self::ArrayInit(_, items) | Self::Unknown(_, items) => items.iter().for_each(f),
            Self::Ternary(c, a, b) => {
                f(c);
                f(a);
                f(b);
            }
        }
    }

    /// Calls `f` on every direct child expression, mutably.
    pub fn children_mut(&mut self, f: &mut impl FnMut(&mut Expr)) {
        match self {
            Self::Arg(_)
            | Self::Local(_)
            | Self::Temp(_)
            | Self::Exception
            | Self::Const(_)
            | Self::Unsigned(..)
            | Self::Token(_)
            | Self::SizeOf(_)
            | Self::Default(_)
            | Self::FnPtr(_) => {}
            Self::Unary(_, e)
            | Self::Conv(_, e)
            | Self::Cast(_, e)
            | Self::As(_, e)
            | Self::Len(e)
            | Self::NewArr(_, e)
            | Self::AddrOf(e)
            | Self::Deref(e)
            | Self::IncDec { target: e, .. } => f(e),
            Self::Binary(_, a, b)
            | Self::Elem(a, b)
            | Self::Assign(a, b)
            | Self::Compound(_, a, b) => {
                f(a);
                f(b);
            }
            Self::Call { this, args, .. } => {
                if let Some(t) = this {
                    f(t);
                }
                args.iter_mut().for_each(f);
            }
            Self::Field { target, .. } | Self::Event { target, .. } => {
                if let Some(t) = target {
                    f(t);
                }
            }
            Self::Property { target, args, .. } => {
                if let Some(t) = target {
                    f(t);
                }
                args.iter_mut().for_each(f);
            }
            Self::Delegate { target, .. } => {
                if let Some(t) = target {
                    f(t);
                }
            }
            Self::ArrayInit(_, items) | Self::Unknown(_, items) => items.iter_mut().for_each(f),
            Self::Ternary(c, a, b) => {
                f(c);
                f(a);
                f(b);
            }
        }
    }

    /// How deeply nested the tree is (a leaf is 1), found without recursion
    /// so it's safe on any tree.
    pub fn depth(&self) -> usize {
        let mut deepest = 0;
        let mut work = vec![(self, 1)];
        while let Some((e, d)) = work.pop() {
            deepest = deepest.max(d);
            e.children(&mut |c| work.push((c, d + 1)));
        }
        deepest
    }

    /// Whether the tree is nested no deeper than [`MAX_EXPRESSION_NESTING`]: the
    /// recursive passes stay well within a thread's stack.
    pub fn within_nesting_limit(&self) -> bool {
        self.depth() <= MAX_EXPRESSION_NESTING
    }

    /// Whether `pred` holds for this expression or any inside it.
    pub fn any(&self, pred: &mut impl FnMut(&Expr) -> bool) -> bool {
        if pred(self) {
            return true;
        }
        let mut found = false;
        self.children(&mut |e| found = found || e.any(pred));
        found
    }

    /// Rewrites bottom-up: children first, then `self`.
    pub fn rewrite(&mut self, f: &mut impl FnMut(&mut Expr)) {
        self.children_mut(&mut |e| e.rewrite(f));
        f(self);
    }

    /// Whether evaluating it has no side effects and reads no memory that a
    /// call or store could change: constants, arguments, locals, temps.
    pub fn is_stable(&self) -> bool {
        match self {
            Self::Arg(_)
            | Self::Local(_)
            | Self::Temp(_)
            | Self::Exception
            | Self::Const(_)
            | Self::Unsigned(..)
            | Self::Token(_)
            | Self::SizeOf(_)
            | Self::Default(_)
            | Self::FnPtr(_) => true,
            Self::AddrOf(e) => matches!(**e, Self::Local(_) | Self::Arg(_)),
            Self::Unary(_, a) | Self::Conv(_, a) => a.is_stable(),
            Self::Binary(op, a, b) if !matches!(op, BinOp::Div | BinOp::Rem) => {
                a.is_stable() && b.is_stable()
            }
            _ => false,
        }
    }

    /// A stable expression with nothing inside it worth evaluating twice:
    /// a variable, a constant, or the address of a local or argument.
    pub fn is_stable_leaf(&self) -> bool {
        match self {
            Self::Arg(_)
            | Self::Local(_)
            | Self::Temp(_)
            | Self::Exception
            | Self::Const(_)
            | Self::Unsigned(..)
            | Self::Token(_)
            | Self::SizeOf(_)
            | Self::Default(_)
            | Self::FnPtr(_) => true,
            Self::AddrOf(e) => matches!(**e, Self::Local(_) | Self::Arg(_)),
            _ => false,
        }
    }

    /// Whether evaluating it can throw: casts, member and element access
    /// through a reference, division.
    pub fn may_throw(&self) -> bool {
        self.any(&mut |e| match e {
            Self::Cast(..)
            | Self::Field {
                target: Some(_), ..
            }
            | Self::Elem(..)
            | Self::Len(_)
            | Self::Deref(_)
            | Self::NewArr(..)
            | Self::Binary(BinOp::Div | BinOp::Rem, ..) => true,
            Self::Call { .. }
            | Self::Property { .. }
            | Self::Event { .. }
            | Self::Unknown(..)
            | Self::ArrayInit(..)
            | Self::Delegate { .. } => true,
            Self::Arg(_)
            | Self::Local(_)
            | Self::Temp(_)
            | Self::Exception
            | Self::Const(_)
            | Self::Unsigned(..)
            | Self::Unary(..)
            | Self::Binary(..)
            | Self::Conv(..)
            | Self::As(..)
            | Self::Field { target: None, .. }
            | Self::AddrOf(_)
            | Self::Token(_)
            | Self::SizeOf(_)
            | Self::Default(_)
            | Self::FnPtr(_)
            | Self::Ternary(..)
            | Self::Assign(..)
            | Self::Compound(..)
            | Self::IncDec { .. } => false,
        })
    }

    /// Whether dropping it unevaluated changes nothing: no side effects and
    /// nothing that can throw.
    pub fn is_pure(&self) -> bool {
        !self.has_side_effects() && !self.may_throw()
    }

    /// Whether it reads `var` (a local, argument or temp).
    pub fn reads(&self, var: &Expr) -> bool {
        self.any(&mut |e| e == var)
    }

    /// Whether evaluating it can have side effects (calls, stores, allocation
    /// of objects with constructors).
    pub fn has_side_effects(&self) -> bool {
        self.any(&mut |e| {
            matches!(
                e,
                Self::Call { .. }
                    | Self::Assign(..)
                    | Self::Compound(..)
                    | Self::IncDec { .. }
                    | Self::Unknown(..)
                    | Self::Property { .. }
            )
        })
    }
}

/// A `catch` clause.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Catch {
    /// The caught type; `None` for a filter that catches anything.
    pub ty: Option<MemberToken>,
    /// The local the exception is stored in.
    pub var: Option<Expr>,
    /// `when (...)`.
    pub filter: Option<Expr>,
    /// Filter code that didn't reduce to one expression.
    pub filter_body: Vec<Stmt>,
    pub body: Vec<Stmt>,
}

/// One `case` group of a `switch`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Case {
    /// The case values; `None` is `default`.
    pub labels: Vec<Option<i64>>,
    pub body: Vec<Stmt>,
}

/// A statement.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum StmtKind {
    Expr(Expr),
    /// A local declaration, `T x = init;`.
    Decl(Expr, Option<Expr>),
    Return(Option<Expr>),
    /// `throw e;` or `throw;`.
    Throw(Option<Expr>),
    /// `goto IL_xxxx;`.
    Goto(u32),
    /// `IL_xxxx:`.
    Label(u32),
    Break,
    Continue,
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    While(Expr, Vec<Stmt>),
    DoWhile(Vec<Stmt>, Expr),
    For {
        init: Option<Box<Stmt>>,
        cond: Expr,
        step: Option<Expr>,
        body: Vec<Stmt>,
    },
    Foreach {
        var: Expr,
        collection: Expr,
        body: Vec<Stmt>,
    },
    Switch(Expr, Vec<Case>),
    Try {
        body: Vec<Stmt>,
        catches: Vec<Catch>,
        finally: Option<Vec<Stmt>>,
        fault: Option<Vec<Stmt>>,
    },
    /// `using (resource) { body }`; the resource is usually `x = expr`.
    Using(Expr, Vec<Stmt>),
    Comment(String),
}

/// A statement and the IL it came from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Stmt {
    pub kind: StmtKind,
    /// The IL byte range, when known.
    pub il: Option<Range<u32>>,
}

impl Stmt {
    pub fn new(kind: StmtKind, il: Option<Range<u32>>) -> Self {
        Self { kind, il }
    }

    pub fn bare(kind: StmtKind) -> Self {
        Self { kind, il: None }
    }

    /// Whether control never continues past it.
    pub fn is_jump(&self) -> bool {
        match &self.kind {
            StmtKind::Return(_)
            | StmtKind::Throw(_)
            | StmtKind::Goto(_)
            | StmtKind::Break
            | StmtKind::Continue => true,
            StmtKind::If(_, a, b) => ends_in_jump(a) && ends_in_jump(b),
            _ => false,
        }
    }

    /// Calls `f` on each expression directly in this statement (not in nested
    /// statements).
    pub fn exprs_mut(&mut self, f: &mut impl FnMut(&mut Expr)) {
        match &mut self.kind {
            StmtKind::Expr(e)
            | StmtKind::If(e, ..)
            | StmtKind::While(e, _)
            | StmtKind::DoWhile(_, e)
            | StmtKind::Switch(e, _)
            | StmtKind::Using(e, _) => f(e),
            StmtKind::Decl(v, init) => {
                f(v);
                if let Some(i) = init {
                    f(i);
                }
            }
            StmtKind::Return(e) | StmtKind::Throw(e) => {
                if let Some(e) = e {
                    f(e)
                }
            }
            StmtKind::For {
                init, cond, step, ..
            } => {
                if let Some(init) = init {
                    init.exprs_mut(f);
                }
                f(cond);
                if let Some(s) = step {
                    f(s);
                }
            }
            StmtKind::Foreach {
                var, collection, ..
            } => {
                f(var);
                f(collection);
            }
            StmtKind::Try { catches, .. } => {
                for c in catches {
                    if let Some(v) = &mut c.var {
                        f(v);
                    }
                    if let Some(e) = &mut c.filter {
                        f(e);
                    }
                }
            }
            StmtKind::Goto(_)
            | StmtKind::Label(_)
            | StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Comment(_) => {}
        }
    }

    /// Calls `f` on each expression directly in this statement.
    pub fn exprs(&self, f: &mut impl FnMut(&Expr)) {
        // Cloning is avoided by a read-only walk mirroring `exprs_mut`.
        match &self.kind {
            StmtKind::Expr(e)
            | StmtKind::If(e, ..)
            | StmtKind::While(e, _)
            | StmtKind::DoWhile(_, e)
            | StmtKind::Switch(e, _)
            | StmtKind::Using(e, _) => f(e),
            StmtKind::Decl(v, init) => {
                f(v);
                if let Some(i) = init {
                    f(i);
                }
            }
            StmtKind::Return(e) | StmtKind::Throw(e) => {
                if let Some(e) = e {
                    f(e)
                }
            }
            StmtKind::For {
                init, cond, step, ..
            } => {
                if let Some(init) = init {
                    init.exprs(f);
                }
                f(cond);
                if let Some(s) = step {
                    f(s);
                }
            }
            StmtKind::Foreach {
                var, collection, ..
            } => {
                f(var);
                f(collection);
            }
            StmtKind::Try { catches, .. } => {
                for c in catches {
                    if let Some(v) = &c.var {
                        f(v);
                    }
                    if let Some(e) = &c.filter {
                        f(e);
                    }
                }
            }
            StmtKind::Goto(_)
            | StmtKind::Label(_)
            | StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Comment(_) => {}
        }
    }

    /// Calls `f` on each nested statement list.
    pub fn blocks_mut(&mut self, f: &mut impl FnMut(&mut Vec<Stmt>)) {
        match &mut self.kind {
            StmtKind::If(_, a, b) => {
                f(a);
                f(b);
            }
            StmtKind::While(_, body)
            | StmtKind::DoWhile(body, _)
            | StmtKind::For { body, .. }
            | StmtKind::Foreach { body, .. }
            | StmtKind::Using(_, body) => f(body),
            StmtKind::Switch(_, cases) => cases.iter_mut().for_each(|c| f(&mut c.body)),
            StmtKind::Try {
                body,
                catches,
                finally,
                fault,
            } => {
                f(body);
                for c in catches {
                    f(&mut c.filter_body);
                    f(&mut c.body);
                }
                if let Some(b) = finally {
                    f(b);
                }
                if let Some(b) = fault {
                    f(b);
                }
            }
            _ => {}
        }
    }

    /// Calls `f` on each nested statement list.
    pub fn blocks<'a>(&'a self, f: &mut impl FnMut(&'a Vec<Stmt>)) {
        match &self.kind {
            StmtKind::If(_, a, b) => {
                f(a);
                f(b);
            }
            StmtKind::While(_, body)
            | StmtKind::DoWhile(body, _)
            | StmtKind::For { body, .. }
            | StmtKind::Foreach { body, .. }
            | StmtKind::Using(_, body) => f(body),
            StmtKind::Switch(_, cases) => cases.iter().for_each(|c| f(&c.body)),
            StmtKind::Try {
                body,
                catches,
                finally,
                fault,
            } => {
                f(body);
                for c in catches {
                    f(&c.filter_body);
                    f(&c.body);
                }
                if let Some(b) = finally {
                    f(b);
                }
                if let Some(b) = fault {
                    f(b);
                }
            }
            _ => {}
        }
    }
}

/// Whether control can't fall off the end of `stmts`.
pub(crate) fn ends_in_jump(stmts: &[Stmt]) -> bool {
    stmts.last().is_some_and(Stmt::is_jump)
}

/// Calls `f` on every expression tree in `stmts`, recursively (each tree root once).
pub(crate) fn walk_exprs(stmts: &[Stmt], f: &mut impl FnMut(&Expr)) {
    for s in stmts {
        s.exprs(f);
        s.blocks(&mut |b| walk_exprs(b, f));
    }
}

/// Calls `f` on every expression tree in `stmts`, recursively, mutably.
pub(crate) fn walk_exprs_mut(stmts: &mut [Stmt], f: &mut impl FnMut(&mut Expr)) {
    for s in stmts {
        s.exprs_mut(f);
        s.blocks_mut(&mut |b| walk_exprs_mut(b, f));
    }
}

/// Calls `f` on every statement list, innermost first.
pub(crate) fn walk_blocks_mut(stmts: &mut Vec<Stmt>, f: &mut impl FnMut(&mut Vec<Stmt>)) {
    for s in stmts.iter_mut() {
        s.blocks_mut(&mut |b| walk_blocks_mut(b, f));
    }
    f(stmts);
}

/// How many times `var` occurs in `stmts`.
pub(crate) fn count_uses(stmts: &[Stmt], var: &Expr) -> usize {
    let mut n = 0;
    walk_exprs(stmts, &mut |e| {
        e.any(&mut |x| {
            if x == var {
                n += 1;
            }
            false
        });
    });
    n
}

/// How many times each expression `key` picks out occurs in `stmts`: what
/// [`count_uses`] gives for every one of them, from a single walk.
pub(crate) fn count_uses_by<K: Hash + Eq>(
    stmts: &[Stmt],
    key: impl Fn(&Expr) -> Option<K>,
) -> HashMap<K, usize> {
    let mut counts = HashMap::new();
    walk_exprs(stmts, &mut |e| {
        e.any(&mut |x| {
            if let Some(k) = key(x) {
                *counts.entry(k).or_insert(0) += 1;
            }
            false
        });
    });
    counts
}

/// [`count_uses_by`] for stack temps, by temp number.
pub(crate) fn temp_use_counts(stmts: &[Stmt]) -> HashMap<u32, usize> {
    count_uses_by(stmts, |e| match e {
        Expr::Temp(t) => Some(*t),
        _ => None,
    })
}

/// Replaces every occurrence of `var` in `e` with `value`.
pub(crate) fn substitute(e: &mut Expr, var: &Expr, value: &Expr) {
    if e == var {
        *e = value.clone();
        return;
    }
    e.children_mut(&mut |c| substitute(c, var, value));
}
