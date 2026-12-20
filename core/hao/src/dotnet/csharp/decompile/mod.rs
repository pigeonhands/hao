//! Pseudo-C# from IL, in the stages of ILSpy's pipeline:
//!
//! 1. `normalize`: macro opcodes to canonical forms.
//! 2. `blocks`: basic blocks and the control flow graph.
//! 3. `stack`: stack simulation into expression trees, with temps where
//!    values cross blocks.
//! 4. `inline`: inlining, compound assignment, property/operator sugar,
//!    `for`/`foreach`/`using`.
//! 5. `structure`: `if`/`else`, loops, `switch`, `try`, `&&`/`||`/`?:`.
//! 6. `names`: local names and declarations.
//! 7. `emit`: C# text with spans.
//!
//! Async/iterator state machines, lambdas' display classes and object
//! initializers show as the compiler generated them.

mod ast;
mod blocks;
mod emit;
mod inline;
mod names;
mod normalize;
mod stack;
mod structure;
mod types;

pub(crate) use emit::{char_literal, float as float_literal, string_literal};

use std::{
    collections::HashMap,
    fmt::{self, Write},
};

use self::{
    ast::{CallKind, Expr, Stmt, StmtKind},
    blocks::Cfg,
    names::Names,
    types::{declaring_type, member_name, Types},
};
use super::{CSharpOptions, CSharpWriter, Decompiled};
use crate::dotnet::{
    entries::{Entry, Method},
    il::{instruction_offsets, HandlerKind, MemberToken},
    signature::TypeSig,
};

/// Why a method body couldn't be decompiled.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct DecompileError(pub String);

/// Bodies bigger than this aren't decompiled.
const MAX_INSTRUCTIONS: usize = 20_000;

/// A decompiled body, ready to write.
pub(crate) struct Body {
    stmts: Vec<Stmt>,
    names: Names,
    locals: Vec<TypeSig>,
    temps: HashMap<u32, TypeSig>,
    /// A constructor's `base(...)` / `this(...)` call.
    initializer: Option<Expr>,
}

/// Runs the pipeline on `method`'s body.
pub(crate) fn decompile_body(method: &Method) -> Result<Body, DecompileError> {
    let err = DecompileError;
    let body = method
        .body
        .as_ref()
        .ok_or_else(|| err("the method has no body".into()))?;
    let len = body.instructions.len();
    if len > MAX_INSTRUCTIONS {
        return Err(err(format!("{len} instructions is too many")));
    }
    for h in &body.exception_handlers {
        let mut starts = vec![h.try_start, h.handler_start];
        if let HandlerKind::Filter(f) = h.kind {
            starts.push(f);
        }
        let bad = starts.iter().any(|l| l.0 >= len)
            || h.try_end.0 > len
            || h.handler_end.0 > len
            || h.try_start.0 >= h.try_end.0
            || h.handler_start.0 >= h.handler_end.0;
        if bad {
            return Err(err("an exception handler is out of range".into()));
        }
    }
    let offsets = instruction_offsets(&body.instructions);
    let insns = normalize::normalize(&body.instructions);
    let cfg = Cfg::build(&insns, &body.exception_handlers).map_err(err)?;
    let lifted = stack::lift(method, body, &insns, &cfg, &offsets).map_err(err)?;
    let mut stmts =
        structure::structure(lifted.blocks, &cfg, &body.exception_handlers).map_err(err)?;
    let types = Types {
        method,
        locals: &body.locals,
        temps: lifted.temp_types,
    };
    inline::run(&mut stmts, &types);
    let mut too_deep = false;
    ast::walk_exprs(&stmts, &mut |e| too_deep |= !e.within_nesting_limit());
    if too_deep {
        return Err(err(ast::too_deep(
            "expression",
            ast::MAX_EXPRESSION_NESTING,
        )));
    }
    let initializer = if method.is_ctor() {
        take_initializer(&mut stmts)
    } else {
        None
    };
    let names = names::name(&mut stmts, &types);
    Ok(Body {
        stmts,
        names,
        locals: body.locals.clone(),
        temps: types.temps,
        initializer,
    })
}

/// Moves a constructor's `base(...)`/`this(...)` call out of its body when
/// it runs first; a plain `object()` call is dropped wherever it is. A call
/// after other statements (field initializers) stays where it runs.
fn take_initializer(stmts: &mut Vec<Stmt>) -> Option<Expr> {
    let i = stmts.iter().position(|s| {
        matches!(&s.kind, StmtKind::Expr(Expr::Call { kind: CallKind::Call, method, this: Some(t), .. })
            if member_name(method) == ".ctor" && **t == Expr::Arg(0))
    })?;
    let first = stmts[..i]
        .iter()
        .all(|s| matches!(s.kind, StmtKind::Label(_) | StmtKind::Comment(_)));
    let StmtKind::Expr(call) = &stmts[i].kind else {
        return None;
    };
    let Expr::Call {
        method: ctor, args, ..
    } = &call
    else {
        return None;
    };
    let object = declaring_type(ctor).is_some_and(|t| {
        t.full_name_is(("System", "Object")) || t.full_name_is(("System", "ValueType"))
    });
    if object && args.is_empty() {
        stmts.remove(i);
        None
    } else if first {
        let StmtKind::Expr(call) = stmts.remove(i).kind else {
            return None;
        };
        Some(call)
    } else {
        None
    }
}

/// Writes ` : base(...)` and the `{ ... }` body.
pub(crate) fn write_body<W: Write>(
    w: &mut CSharpWriter<'_, W>,
    method: &Method,
    body: &Body,
) -> fmt::Result {
    let types = Types {
        method,
        locals: &body.locals,
        temps: body.temps.clone(),
    };
    let mut e = emit::Emitter {
        w,
        names: &body.names,
        types: &types,
        this_type: method.declaring_type.upgrade(),
    };
    if let Some(init) = &body.initializer {
        e.w.write_str(" : ")?;
        e.expr(init, 0)?;
    }
    e.w.open_block()?;
    e.stmts(&body.stmts)?;
    e.w.close_block()
}

fn decompile(
    method: &Method,
    own: Option<MemberToken>,
    options: CSharpOptions,
) -> Result<Decompiled, DecompileError> {
    let body = match &method.body {
        Some(_) => Some(decompile_body(method)?),
        None => None,
    };
    let mut w = CSharpWriter::spanned(options);
    if let Some(t) = method.declaring_type.upgrade() {
        w.type_generics = t
            .get()
            .generic_params
            .iter()
            .map(|g| g.get().name.clone())
            .collect();
    }
    w.method_generics = method
        .generic_params
        .iter()
        .map(|g| g.get().name.clone())
        .collect();
    w.member = own;
    super::write_method(&mut w, method, body.as_ref())
        .map_err(|_| DecompileError("writing failed".into()))?;
    Ok(w.finish())
}

impl Method {
    /// Decompiles the method to pseudo-C#: its declaration and body, with
    /// spans for highlighting and navigation and the IL range of each
    /// statement. A method without a body gives just its declaration.
    ///
    /// The output reads like C# but isn't always valid C#: compiler-generated
    /// state machines, lambdas and some control flow show as they're compiled.
    pub fn decompile(&self) -> Result<Decompiled, DecompileError> {
        decompile(self, None, CSharpOptions::default())
    }

    /// [`decompile`](Self::decompile) with `options` (such as
    /// [`compact`](CSharpOptions::compact)).
    pub fn decompile_with(&self, options: CSharpOptions) -> Result<Decompiled, DecompileError> {
        decompile(self, None, options)
    }
}

impl Entry<Method> {
    /// [`Method::decompile`], with the method's name targeting this entry.
    pub fn decompile(&self) -> Result<Decompiled, DecompileError> {
        self.decompile_with(CSharpOptions::default())
    }

    /// [`decompile`](Self::decompile) with `options`.
    pub fn decompile_with(&self, options: CSharpOptions) -> Result<Decompiled, DecompileError> {
        decompile(
            &self.get(),
            Some(MemberToken::Method(self.clone())),
            options,
        )
    }
}
