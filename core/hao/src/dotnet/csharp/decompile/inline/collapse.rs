//! Collapsing compiled shapes: array initializers, `x++`/`++x` inside
//! expressions, and `x = e; return x;`.

use super::super::{
    ast::{
        count_uses_by, substitute, temp_use_counts, walk_blocks_mut, BinOp, Const, Expr, Stmt,
        StmtKind,
    },
    names::Var,
    types::token_type,
};
use super::temps::{head_exprs, scan, temp_store, Scan};
use crate::dotnet::{
    il::MemberToken,
    signature::{PrimitiveType, TypeSig},
};

/// `t = new T[n]; t[0] = a; ...; use(t)` into `use(new T[] { a, ... })`, and
/// `RuntimeHelpers.InitializeArray` from field data.
pub(super) fn array_initializers(stmts: &mut Vec<Stmt>) {
    fn pass(list: &mut Vec<Stmt>) {
        let mut i = 0;
        while i < list.len() {
            let Some((t, Expr::NewArr(ty, len))) =
                temp_store(&list[i]).map(|(t, v)| (t.clone(), v.clone()))
            else {
                i += 1;
                continue;
            };
            let Expr::Const(Const::I4(n)) = *len else {
                i += 1;
                continue;
            };
            let mut items = Vec::new();
            let mut j = i + 1;
            // Field data: RuntimeHelpers.InitializeArray(t, ldtoken field).
            if let Some(Stmt {
                kind: StmtKind::Expr(Expr::Call { method, args, .. }),
                ..
            }) = list.get(j)
            {
                if method.name_is("InitializeArray") && args.len() == 2 && args[0] == t {
                    if let Expr::Token(MemberToken::Field(f)) = &args[1] {
                        if let Some(data) = &f.get().initial_value {
                            if let Some(values) = decode_array(&ty, data, n as usize) {
                                items = values;
                                j += 1;
                            }
                        }
                    }
                }
            }
            if items.is_empty() {
                while let Some(Stmt {
                    kind: StmtKind::Expr(Expr::Assign(target, value)),
                    ..
                }) = list.get(j)
                {
                    match &**target {
                        Expr::Elem(a, idx) if **a == t && **idx == Expr::i4(items.len() as i32) => {
                            items.push((**value).clone());
                            j += 1;
                        }
                        _ => break,
                    }
                }
            }
            if items.len() != n as usize || n == 0 {
                i += 1;
                continue;
            }
            let init = Expr::ArrayInit(ty, items);
            list.drain(i + 1..j);
            list[i].kind = StmtKind::Expr(Expr::assign(t, init));
            i += 1;
        }
    }
    walk_blocks_mut(stmts, &mut pass);
}

/// Decodes `n` primitive elements from an array's field data.
fn decode_array(ty: &MemberToken, data: &[u8], n: usize) -> Option<Vec<Expr>> {
    let TypeSig::Primitive(p) = token_type(ty)? else {
        return None;
    };
    let size = p.size()?;
    if data.len() < size * n {
        return None;
    }
    Some(
        data.chunks(size)
            .take(n)
            .map(|c| {
                let mut b = [0u8; 8];
                b[..size].copy_from_slice(c);
                let v = i64::from_le_bytes(b);
                Expr::Const(match p {
                    PrimitiveType::Boolean => Const::Bool(v != 0),
                    PrimitiveType::Char => Const::Char(v as u16),
                    PrimitiveType::I1 => Const::I4(v as i8 as i32),
                    PrimitiveType::I2 => Const::I4(v as i16 as i32),
                    PrimitiveType::I4 => Const::I4(v as i32),
                    PrimitiveType::U1 | PrimitiveType::U2 => Const::I4(v as i32),
                    PrimitiveType::U4 => Const::I8(v as u32 as i64),
                    PrimitiveType::R4 => Const::R4(f32::from_bits(v as u32)),
                    PrimitiveType::R8 => Const::R8(f64::from_bits(v as u64)),
                    _ => Const::I8(v),
                })
            })
            .collect(),
    )
}

/// `t = x; x = x + 1; use(t)` into `use(x++)`, and the `++x` form.
pub(super) fn increments_in_expressions(stmts: &mut Vec<Stmt>) {
    let temp_uses = temp_use_counts(stmts);
    walk_blocks_mut(stmts, &mut |list| {
        let mut i = 0;
        while i + 2 < list.len() {
            let found = (|| {
                let (t, v) = temp_store(&list[i])?;
                let StmtKind::Expr(Expr::Assign(target, value)) = &list[i + 1].kind else {
                    return None;
                };
                let Expr::Binary(op @ (BinOp::Add | BinOp::Sub), x, one) = &**value else {
                    return None;
                };
                if **one != Expr::i4(1)
                    || x != target
                    || !matches!(**target, Expr::Local(_) | Expr::Arg(_))
                {
                    return None;
                }
                let pre = if v == &**target {
                    false
                } else if v == &**value {
                    true
                } else {
                    return None;
                };
                let Expr::Temp(temp) = t else { unreachable!() };
                if temp_uses.get(temp) != Some(&2) {
                    return None;
                }
                Some((
                    t.clone(),
                    Expr::IncDec {
                        pre,
                        inc: *op == BinOp::Add,
                        target: target.clone(),
                    },
                ))
            })();
            if let Some((t, inc)) = found {
                let mut done = false;
                if let Some(exprs) = head_exprs(&mut list[i + 2]) {
                    for e in exprs {
                        if scan(e, &t, false) == Scan::Found {
                            substitute(e, &t, &inc);
                            done = true;
                            break;
                        }
                    }
                }
                if done {
                    list.drain(i..i + 2);
                    continue;
                }
            }
            i += 1;
        }
    });
}

/// `x = e; return x;` into `return e;` when `x` is read nowhere else.
pub(super) fn return_locals(stmts: &mut Vec<Stmt>) {
    let mut candidates: Vec<(Expr, usize)> = Vec::new();
    fn find(list: &[Stmt], out: &mut Vec<(Expr, usize)>) {
        for w in list.windows(2) {
            if let (StmtKind::Expr(Expr::Assign(t, _)), StmtKind::Return(Some(r))) =
                (&w[0].kind, &w[1].kind)
            {
                if **t == *r && matches!(r, Expr::Local(_) | Expr::Temp(_)) {
                    match out.iter_mut().find(|(v, _)| v == r) {
                        Some((_, n)) => *n += 1,
                        None => out.push((r.clone(), 1)),
                    }
                }
            }
        }
        for s in list {
            s.blocks(&mut |b| find(b, out));
        }
    }
    find(stmts, &mut candidates);
    if candidates.is_empty() {
        return;
    }
    // Uses before any pair is collapsed.
    let uses = count_uses_by(stmts, Var::of);
    for (var, pairs) in candidates {
        // Each pair has one store and one read; anything else keeps the variable.
        let count = Var::of(&var).and_then(|v| uses.get(&v)).copied();
        if count.unwrap_or(0) != pairs * 2 {
            continue;
        }
        walk_blocks_mut(stmts, &mut |list| {
            let mut i = 0;
            while i + 1 < list.len() {
                let hit = matches!(
                    (&list[i].kind, &list[i + 1].kind),
                    (StmtKind::Expr(Expr::Assign(t, _)), StmtKind::Return(Some(r))) if **t == var && *r == var
                );
                if hit {
                    let StmtKind::Expr(Expr::Assign(_, value)) = list.remove(i).kind else {
                        unreachable!()
                    };
                    list[i].kind = StmtKind::Return(Some(*value));
                }
                i += 1;
            }
        });
    }
}
