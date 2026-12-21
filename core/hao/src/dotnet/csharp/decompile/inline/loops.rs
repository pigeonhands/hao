//! `for`, `foreach` and `using` from their compiled shapes.

use super::super::ast::{
    count_uses, walk_blocks_mut, walk_exprs, BinOp, Const, Expr, Stmt, StmtKind, UnOp,
};
use crate::dotnet::signature::PrimitiveType;

fn is_step_of(s: &Stmt, var: &Expr) -> Option<Expr> {
    let StmtKind::Expr(e) = &s.kind else {
        return None;
    };
    let target = match e {
        Expr::IncDec { target, .. } | Expr::Compound(_, target, _) | Expr::Assign(target, _) => {
            target
        }
        _ => return None,
    };
    (**target == *var).then(|| e.clone())
}

pub(super) fn has_continue(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match &s.kind {
        StmtKind::Continue => true,
        StmtKind::While(..)
        | StmtKind::DoWhile(..)
        | StmtKind::For { .. }
        | StmtKind::Foreach { .. } => false,
        _ => {
            let mut found = false;
            s.blocks(&mut |b| found |= has_continue(b));
            found
        }
    })
}

fn assigns(stmts: &[Stmt], var: &Expr) -> bool {
    let mut found = false;
    walk_exprs(stmts, &mut |e| {
        found |= e.any(&mut |x| match x {
            Expr::Assign(t, _) | Expr::Compound(_, t, _) => **t == *var,
            Expr::IncDec { target, .. } => **target == *var,
            Expr::AddrOf(t) => **t == *var,
            _ => false,
        })
    });
    found
}

/// `for`, `foreach` and `using` from their compiled shapes.
pub(super) fn loops(stmts: &mut Vec<Stmt>) {
    type Merge = fn(&Stmt, &Stmt, &[Stmt]) -> Option<Vec<Stmt>>;
    let passes: [Merge; 4] = [
        |a, b, _| make_for(a, b).map(|s| vec![s]),
        make_foreach_enumerator,
        |a, b, _| make_using(a, b).map(|s| vec![s]),
        |a, b, all| make_foreach_array(a, b, all).map(|s| vec![s]),
    ];
    for pass in passes {
        let snapshot = stmts.clone();
        walk_blocks_mut(stmts, &mut |list| {
            let mut i = 0;
            while i + 1 < list.len() {
                if let Some(merged) = pass(&list[i], &list[i + 1], &snapshot) {
                    list.splice(i..i + 2, merged);
                }
                i += 1;
            }
        });
    }
}

fn make_for(init: &Stmt, lp: &Stmt) -> Option<Stmt> {
    let StmtKind::Expr(Expr::Assign(var, _)) = &init.kind else {
        return None;
    };
    if !matches!(**var, Expr::Local(_)) {
        return None;
    }
    let StmtKind::While(cond, body) = &lp.kind else {
        return None;
    };
    if !cond.reads(var) || has_continue(body) {
        return None;
    }
    let step = is_step_of(body.last()?, var)?;
    let mut body = body.clone();
    body.pop();
    Some(Stmt::new(
        StmtKind::For {
            init: Some(Box::new(init.clone())),
            cond: cond.clone(),
            step: Some(step),
            body,
        },
        init.il.clone(),
    ))
}

fn make_using(init: &Stmt, tr: &Stmt) -> Option<Stmt> {
    let StmtKind::Expr(assign @ Expr::Assign(var, _)) = &init.kind else {
        return None;
    };
    let StmtKind::Try {
        body,
        catches,
        finally: Some(finally),
        fault: None,
    } = &tr.kind
    else {
        return None;
    };
    if !catches.is_empty() {
        return None;
    }
    let disposes = |s: &Stmt| match &s.kind {
        StmtKind::Expr(Expr::Call {
            method,
            this: Some(t),
            ..
        }) => {
            method.name_is("Dispose")
                && (**t == **var || matches!(&**t, Expr::Cast(_, x) if **x == **var))
        }
        _ => false,
    };
    let ok = match finally.as_slice() {
        [s] if disposes(s) => true,
        [Stmt {
            kind: StmtKind::If(c, then, els),
            ..
        }] => {
            els.is_empty()
                && matches!(then.as_slice(), [s] if disposes(s))
                && *c == Expr::binary(BinOp::Ne, (**var).clone(), Expr::Const(Const::Null))
        }
        _ => false,
    };
    ok.then(|| {
        Stmt::new(
            StmtKind::Using(assign.clone(), body.clone()),
            init.il.clone(),
        )
    })
}

/// `e = c.GetEnumerator(); try { while (e.MoveNext()) { x = e.Current; ... } ... }
/// finally { Dispose }` into `foreach (x in c) { ... }` and what followed the
/// loop in the `try`.
fn make_foreach_enumerator(init: &Stmt, tr: &Stmt, all: &[Stmt]) -> Option<Vec<Stmt>> {
    let StmtKind::Expr(Expr::Assign(e, get)) = &init.kind else {
        return None;
    };
    let Expr::Call {
        method,
        this: Some(collection),
        args,
        ..
    } = &**get
    else {
        return None;
    };
    if !method.name_is("GetEnumerator") || !args.is_empty() {
        return None;
    }
    let StmtKind::Try {
        body,
        catches,
        finally: Some(finally),
        fault: None,
    } = &tr.kind
    else {
        return None;
    };
    if !catches.is_empty() || !only_disposes(finally, e) {
        return None;
    }
    let (
        Stmt {
            kind: StmtKind::While(cond, loop_body),
            ..
        },
        after,
    ) = body.split_first()?
    else {
        return None;
    };
    if count_uses(after, e) > 0 {
        return None;
    }
    let Expr::Call {
        method: next,
        this: Some(t),
        ..
    } = cond
    else {
        return None;
    };
    if !next.name_is("MoveNext") || **t != **e {
        return None;
    }
    let (first, rest) = loop_body.split_first()?;
    let StmtKind::Expr(Expr::Assign(var, current)) = &first.kind else {
        return None;
    };
    let Expr::Property {
        name,
        target: Some(t),
        ..
    } = &**current
    else {
        return None;
    };
    if name != "Current" || **t != **e || !matches!(**var, Expr::Local(_)) {
        return None;
    }
    // The enumerator: the store, MoveNext, Current, and Dispose in the finally.
    if assigns(rest, e) || count_uses(rest, e) > 0 {
        return None;
    }
    let _ = all;
    let mut out = vec![Stmt::new(
        StmtKind::Foreach {
            var: (**var).clone(),
            collection: (**collection).clone(),
            body: rest.to_vec(),
        },
        init.il.clone(),
    )];
    out.extend(after.iter().cloned());
    Some(out)
}

/// Whether `finally` does nothing but dispose `enumerator`: directly, behind
/// a null check, or through a cast copy (`d = e as IDisposable`).
fn only_disposes(finally: &[Stmt], enumerator: &Expr) -> bool {
    fn is_alias(x: &Expr, aliases: &[Expr]) -> bool {
        match x {
            Expr::Cast(_, inner) | Expr::As(_, inner) => aliases.contains(inner),
            x => aliases.contains(x),
        }
    }
    fn null_check(c: &Expr, aliases: &[Expr]) -> bool {
        match c {
            Expr::Binary(BinOp::Eq | BinOp::Ne, x, null) => {
                **null == Expr::Const(Const::Null) && is_alias(x, aliases)
            }
            Expr::Unary(UnOp::Not, x) => null_check(x, aliases),
            x => is_alias(x, aliases),
        }
    }
    fn check(list: &[Stmt], aliases: &mut Vec<Expr>) -> bool {
        list.iter().all(|s| match &s.kind {
            StmtKind::Expr(Expr::Call {
                method,
                this: Some(t),
                args,
                ..
            }) => method.name_is("Dispose") && args.is_empty() && is_alias(t, aliases),
            StmtKind::Expr(Expr::Assign(target, value))
                if matches!(**target, Expr::Local(_) | Expr::Temp(_))
                    && is_alias(value, aliases) =>
            {
                aliases.push((**target).clone());
                true
            }
            StmtKind::If(c, then, els) => {
                null_check(c, aliases) && check(then, aliases) && check(els, aliases)
            }
            StmtKind::Label(_) => true,
            _ => false,
        })
    }
    check(finally, &mut vec![enumerator.clone()])
}

fn make_foreach_array(copy: &Stmt, lp: &Stmt, all: &[Stmt]) -> Option<Stmt> {
    let StmtKind::Expr(Expr::Assign(array, collection)) = &copy.kind else {
        return None;
    };
    if !matches!(**array, Expr::Local(_)) {
        return None;
    }
    let StmtKind::For {
        init: Some(init),
        cond,
        step: Some(step),
        body,
    } = &lp.kind
    else {
        return None;
    };
    let StmtKind::Expr(Expr::Assign(index, zero)) = &init.kind else {
        return None;
    };
    if **zero != Expr::i4(0) {
        return None;
    }
    let len = Expr::Len(array.clone());
    let bound = [
        Expr::binary(
            BinOp::Lt,
            (**index).clone(),
            Expr::Conv(PrimitiveType::I4, Box::new(len.clone())),
        ),
        Expr::binary(BinOp::Lt, (**index).clone(), len),
    ];
    if !bound.contains(cond) {
        return None;
    }
    let is_inc = matches!(step, Expr::IncDec { inc: true, target, .. } if **target == **index)
        || matches!(step, Expr::Compound(BinOp::Add, t, one) if **t == **index && **one == Expr::i4(1));
    if !is_inc {
        return None;
    }
    let (first, rest) = body.split_first()?;
    let StmtKind::Expr(Expr::Assign(var, elem)) = &first.kind else {
        return None;
    };
    if **elem != Expr::Elem(array.clone(), index.clone()) || !matches!(**var, Expr::Local(_)) {
        return None;
    }
    // The index and the array copy are used only by the loop itself.
    if count_uses(rest, index) > 0 || count_uses(rest, array) > 0 {
        return None;
    }
    if count_uses(all, index) != 4 || count_uses(all, array) != 3 {
        return None;
    }
    Some(Stmt::new(
        StmtKind::Foreach {
            var: (**var).clone(),
            collection: (**collection).clone(),
            body: rest.to_vec(),
        },
        copy.il.clone(),
    ))
}
