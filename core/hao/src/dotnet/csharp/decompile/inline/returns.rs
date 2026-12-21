//! Tidying returns and `continue`s: implicit trailing returns, boolean
//! returns, and inverted `continue` guards.

use super::super::{
    ast::{walk_blocks_mut, BinOp, Const, Expr, Stmt, StmtKind, UnOp},
    types::Types,
};
use super::loops::has_continue;

/// A `void` method's final `return;` is implicit.
pub(super) fn drop_trailing_return(stmts: &mut Vec<Stmt>) {
    if matches!(stmts.last().map(|s| &s.kind), Some(StmtKind::Return(None))) {
        stmts.pop();
    }
}

/// `if (c) return x; return false;` into `return c && x;` (and `||` for
/// `true`), and `if (c) return 1; return 2;` into `return c ? 1 : 2;`, as
/// C# compiles those returns.
pub(super) fn bool_returns(stmts: &mut Vec<Stmt>, types: &Types) {
    walk_blocks_mut(stmts, &mut |list| {
        let mut i = 0;
        while i + 1 < list.len() {
            let merged = match (&list[i].kind, &list[i + 1].kind) {
                (StmtKind::If(c, then, els), StmtKind::Return(Some(other))) if els.is_empty() => {
                    match then.as_slice() {
                        [Stmt {
                            kind: StmtKind::Return(Some(x)),
                            ..
                        }] if types.is_bool(x) => match other {
                            Expr::Const(Const::Bool(false)) => {
                                Some(Expr::binary(BinOp::AndAlso, c.clone(), x.clone()))
                            }
                            Expr::Const(Const::Bool(true)) => {
                                Some(Expr::binary(BinOp::OrElse, c.clone().not(), x.clone()))
                            }
                            _ => None,
                        },
                        [Stmt {
                            kind: StmtKind::Return(Some(x @ Expr::Const(_))),
                            ..
                        }] if i == 0 && list.len() == 2 && matches!(other, Expr::Const(_)) => {
                            Some(match c {
                                Expr::Unary(UnOp::Not, inner) => Expr::Ternary(
                                    inner.clone(),
                                    Box::new(other.clone()),
                                    Box::new(x.clone()),
                                ),
                                c => Expr::Ternary(
                                    Box::new(c.clone()),
                                    Box::new(x.clone()),
                                    Box::new(other.clone()),
                                ),
                            })
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some(e) = merged {
                let il = list[i].il.clone();
                list.splice(i..i + 2, [Stmt::new(StmtKind::Return(Some(e)), il)]);
            }
            i += 1;
        }
    });
}

/// In a loop body, `if (c) continue; rest` into `if (!c) { rest }`.
pub(super) fn invert_continues(stmts: &mut [Stmt]) {
    for s in stmts.iter_mut() {
        s.blocks_mut(&mut |b| invert_continues(b));
        let body = match &mut s.kind {
            StmtKind::While(_, body)
            | StmtKind::For { body, .. }
            | StmtKind::Foreach { body, .. } => body,
            _ => continue,
        };
        let Some(i) = body.iter().position(|s| {
            matches!(&s.kind, StmtKind::If(_, then, els)
                if els.is_empty() && matches!(then.as_slice(), [Stmt { kind: StmtKind::Continue, .. }]))
        }) else {
            continue;
        };
        if i + 1 == body.len() {
            body.pop();
            continue;
        }
        let rest: Vec<Stmt> = body.drain(i + 1..).collect();
        if has_continue(&rest) {
            body.extend(rest);
            continue;
        }
        if let StmtKind::If(c, then, _) = &mut body[i].kind {
            *c = std::mem::replace(c, Expr::Const(Const::Null)).not();
            *then = rest;
        }
    }
}
