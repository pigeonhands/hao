//! Inlining stack temps and re-typing what they leave behind.

use super::super::{
    ast::{
        substitute, temp_use_counts, walk_blocks_mut, BinOp, Const, Expr, Stmt, StmtKind,
        MAX_EXPRESSION_NESTING,
    },
    types::{method_sig, Types},
};
use crate::dotnet::signature::TypeSig;

/// Where `var` is reached when evaluating `e` left to right.
#[derive(PartialEq, Eq)]
pub(super) enum Scan {
    Found,
    /// Something with a side effect runs first.
    Blocked,
    NotFound,
}

/// `conditional_ok` is whether `var` may move into code that only runs on
/// some paths (an arm of `?:`, the right of `&&`/`||`): not when its value
/// has effects or can throw.
pub(super) fn scan(e: &Expr, var: &Expr, conditional_ok: bool) -> Scan {
    if e == var {
        return Scan::Found;
    }
    let mut result = Scan::NotFound;
    let mut visit = |c: &Expr, conditional: bool| {
        if result == Scan::NotFound {
            result = match scan(c, var, conditional_ok) {
                Scan::Found if conditional && !conditional_ok => Scan::Blocked,
                other => other,
            };
        }
    };
    match e {
        Expr::Ternary(c, a, b) => {
            visit(c, false);
            visit(a, true);
            visit(b, true);
        }
        Expr::Binary(BinOp::AndAlso | BinOp::OrElse, a, b) => {
            visit(a, false);
            visit(b, true);
        }
        _ => e.children(&mut |c| visit(c, false)),
    }
    if result == Scan::NotFound
        && matches!(
            e,
            Expr::Call { .. }
                | Expr::Assign(..)
                | Expr::Compound(..)
                | Expr::IncDec { .. }
                | Expr::Property { .. }
                | Expr::Unknown(..)
        )
    {
        Scan::Blocked
    } else {
        result
    }
}

/// The expressions of a statement that run once, in order, before anything
/// nested; `None` for loops, whose conditions run repeatedly.
pub(super) fn head_exprs(s: &mut Stmt) -> Option<Vec<&mut Expr>> {
    Some(match &mut s.kind {
        StmtKind::Expr(e)
        | StmtKind::If(e, ..)
        | StmtKind::Switch(e, _)
        | StmtKind::Using(e, _) => {
            vec![e]
        }
        StmtKind::Return(Some(e)) | StmtKind::Throw(Some(e)) => vec![e],
        StmtKind::Decl(_, Some(e)) => vec![e],
        _ => return None,
    })
}

pub(super) fn temp_store(s: &Stmt) -> Option<(&Expr, &Expr)> {
    match &s.kind {
        StmtKind::Expr(Expr::Assign(t, v)) if matches!(**t, Expr::Temp(_)) => Some((t, v)),
        _ => None,
    }
}

/// Inlines temps stored once and read once by the next statement.
pub(super) fn inline_temps(stmts: &mut Vec<Stmt>) {
    loop {
        // Uses as they stand at the start of the round.
        let uses_at_start = temp_use_counts(stmts);
        let mut changed = false;
        walk_blocks_mut(stmts, &mut |list| {
            let mut i = 0;
            while i < list.len() {
                let Some((t, v)) = temp_store(&list[i]) else {
                    i += 1;
                    continue;
                };
                let (t, v) = (t.clone(), v.clone());
                let Expr::Temp(temp) = t else { unreachable!() };
                let uses = uses_at_start.get(&temp).copied().unwrap_or(0);
                // `uses` counts the store's target too.
                if uses == 1 {
                    if !v.is_pure() {
                        list[i].kind = StmtKind::Expr(v);
                        i += 1;
                    } else {
                        list.remove(i);
                    }
                    changed = true;
                    continue;
                }
                if uses == 2 && i + 1 < list.len() {
                    let next = &mut list[i + 1];
                    if let Some(exprs) = head_exprs(next) {
                        let mut done = false;
                        for e in exprs {
                            match scan(e, &t, v.is_pure()) {
                                // Merging can't nest deeper than both trees together.
                                Scan::Found if e.depth() + v.depth() > MAX_EXPRESSION_NESTING => {
                                    break
                                }
                                Scan::Found => {
                                    substitute(e, &t, &v);
                                    done = true;
                                    break;
                                }
                                Scan::Blocked => break,
                                Scan::NotFound => {}
                            }
                        }
                        if done {
                            let il = list[i].il.clone();
                            list.remove(i);
                            if let (Some(a), Some(b)) = (il, list[i].il.clone()) {
                                list[i].il = Some(a.start.min(b.start)..a.end.max(b.end));
                            }
                            changed = true;
                            continue;
                        }
                    }
                }
                i += 1;
            }
        });
        if !changed {
            return;
        }
    }
}

/// Re-types literals now that temps are gone: `return c ? 1 : 0` in a
/// `bool` method, `flag = 1`, ...
pub(super) fn retype(stmts: &mut [Stmt], types: &Types) {
    let ret = types.method.signature.ret.clone();
    fn walk(stmts: &mut [Stmt], types: &Types, ret: &TypeSig) {
        for s in stmts.iter_mut() {
            if let StmtKind::Return(Some(e)) = &mut s.kind {
                let v = std::mem::replace(e, Expr::Const(Const::Null));
                *e = types.coerce(v, Some(ret));
            }
            s.exprs_mut(&mut |e| {
                e.rewrite(&mut |x| {
                    if let Expr::Assign(target, value) = x {
                        let ty = types.of(target);
                        let v = std::mem::replace(&mut **value, Expr::Const(Const::Null));
                        **value = types.coerce(v, ty.as_ref());
                    }
                    if let Expr::Call { method, args, .. } = x {
                        if let Some(sig) = method_sig(method) {
                            for (a, ty) in args.iter_mut().zip(&sig.params) {
                                let v = std::mem::replace(a, Expr::Const(Const::Null));
                                *a = types.coerce(v, Some(ty));
                            }
                        }
                    }
                    simplify_ternary(x, types);
                })
            });
            s.blocks_mut(&mut |b| walk(b, types, ret));
        }
    }
    walk(stmts, types, &ret);
}

/// `c ? true : x` is `c || x`, `c ? x : false` is `c && x`.
fn simplify_ternary(e: &mut Expr, types: &Types) {
    let Expr::Ternary(c, a, b) = e else { return };
    let t = |x: &Expr| matches!(x, Expr::Const(Const::Bool(true)));
    let f = |x: &Expr| matches!(x, Expr::Const(Const::Bool(false)));
    let new = if t(a) && f(b) {
        (**c).clone()
    } else if f(a) && t(b) {
        (**c).clone().not()
    } else if t(a) && types.is_bool(b) {
        Expr::binary(BinOp::OrElse, (**c).clone(), (**b).clone())
    } else if f(b) && types.is_bool(a) {
        Expr::binary(BinOp::AndAlso, (**c).clone(), (**a).clone())
    } else if f(a) && types.is_bool(b) {
        Expr::binary(BinOp::AndAlso, (**c).clone().not(), (**b).clone())
    } else if t(b) && types.is_bool(a) {
        Expr::binary(BinOp::OrElse, (**c).clone().not(), (**a).clone())
    } else {
        return;
    };
    *e = new;
}
