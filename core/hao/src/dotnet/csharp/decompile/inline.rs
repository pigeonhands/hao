//! Stage 4: tidies the structured statements.
//!
//! - Stack temps stored once and read once in the next statement are
//!   inlined, unless that would reorder side effects.
//! - Array initializers, `x++`/`++x` in expressions, and `x = e; return x;`
//!   collapse.
//! - `get_X()`/`set_X(v)` become properties, `add_X`/`remove_X` events,
//!   `op_*` calls operators and `string.Concat` `+`.
//! - `x = x op y` becomes `x op= y` or `x++`.
//! - Loops become `for`, `foreach` (arrays and enumerators) and `try/finally`
//!   around `Dispose` becomes `using`.

use super::{
    ast::{
        count_uses, substitute, walk_blocks_mut, walk_exprs, walk_exprs_mut, BinOp, CallKind,
        Const, Expr, Stmt, StmtKind, UnOp, MAX_EXPRESSION_NESTING,
    },
    types::{declaring_type, member_name, method_sig, token_type, Types},
};
use crate::dotnet::{
    il::MemberToken,
    md::streams::tables_stream::MethodFlags,
    signature::{PrimitiveType, TypeSig},
};

/// Runs every pass over `stmts`.
pub(crate) fn run(stmts: &mut Vec<Stmt>, types: &Types) {
    for _ in 0..3 {
        retype(stmts, types);
        inline_temps(stmts);
        array_initializers(stmts);
        increments_in_expressions(stmts);
        return_locals(stmts);
    }
    sugar(stmts, types);
    inline_temps(stmts);
    compound_assignments(stmts);
    loops(stmts);
    bool_returns(stmts, types);
    invert_continues(stmts);
    drop_trailing_return(stmts);
}

/// Where `var` is reached when evaluating `e` left to right.
#[derive(PartialEq, Eq)]
enum Scan {
    Found,
    /// Something with a side effect runs first.
    Blocked,
    NotFound,
}

/// `conditional_ok` is whether `var` may move into code that only runs on
/// some paths (an arm of `?:`, the right of `&&`/`||`): not when its value
/// has effects or can throw.
fn scan(e: &Expr, var: &Expr, conditional_ok: bool) -> Scan {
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
fn head_exprs(s: &mut Stmt) -> Option<Vec<&mut Expr>> {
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

fn temp_store(s: &Stmt) -> Option<(&Expr, &Expr)> {
    match &s.kind {
        StmtKind::Expr(Expr::Assign(t, v)) if matches!(**t, Expr::Temp(_)) => Some((t, v)),
        _ => None,
    }
}

/// Inlines temps stored once and read once by the next statement.
fn inline_temps(stmts: &mut Vec<Stmt>) {
    loop {
        let snapshot = stmts.clone();
        let mut changed = false;
        walk_blocks_mut(stmts, &mut |list| {
            let mut i = 0;
            while i < list.len() {
                let Some((t, v)) = temp_store(&list[i]) else {
                    i += 1;
                    continue;
                };
                let (t, v) = (t.clone(), v.clone());
                let uses = count_uses(&snapshot, &t);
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
fn retype(stmts: &mut [Stmt], types: &Types) {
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

/// `t = new T[n]; t[0] = a; ...; use(t)` into `use(new T[] { a, ... })`, and
/// `RuntimeHelpers.InitializeArray` from field data.
fn array_initializers(stmts: &mut Vec<Stmt>) {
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
fn increments_in_expressions(stmts: &mut Vec<Stmt>) {
    let snapshot = stmts.clone();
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
                if count_uses(&snapshot, t) != 2 {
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
fn return_locals(stmts: &mut Vec<Stmt>) {
    let snapshot = stmts.clone();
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
    find(&snapshot, &mut candidates);
    for (var, pairs) in candidates {
        // Each pair has one store and one read; anything else keeps the variable.
        if count_uses(&snapshot, &var) != pairs * 2 {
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

fn is_special_name(method: &MemberToken) -> bool {
    match method {
        MemberToken::Method(m) => m.get().flags.contains(MethodFlags::SpecialName),
        _ => true,
    }
}

fn strip_addr(e: Box<Expr>) -> Box<Expr> {
    match *e {
        Expr::AddrOf(inner) => inner,
        _ => e,
    }
}

fn operator(name: &str) -> Option<Result<BinOp, UnOp>> {
    Some(match name {
        "op_Addition" => Ok(BinOp::Add),
        "op_Subtraction" => Ok(BinOp::Sub),
        "op_Multiply" => Ok(BinOp::Mul),
        "op_Division" => Ok(BinOp::Div),
        "op_Modulus" => Ok(BinOp::Rem),
        "op_BitwiseAnd" => Ok(BinOp::And),
        "op_BitwiseOr" => Ok(BinOp::Or),
        "op_ExclusiveOr" => Ok(BinOp::Xor),
        "op_LeftShift" => Ok(BinOp::Shl),
        "op_RightShift" => Ok(BinOp::Shr),
        "op_Equality" => Ok(BinOp::Eq),
        "op_Inequality" => Ok(BinOp::Ne),
        "op_LessThan" => Ok(BinOp::Lt),
        "op_LessThanOrEqual" => Ok(BinOp::Le),
        "op_GreaterThan" => Ok(BinOp::Gt),
        "op_GreaterThanOrEqual" => Ok(BinOp::Ge),
        "op_UnaryNegation" => Err(UnOp::Neg),
        "op_LogicalNot" => Err(UnOp::Not),
        "op_OnesComplement" => Err(UnOp::BitNot),
        _ => return None,
    })
}

fn is_string_concat(method: &MemberToken) -> bool {
    method.name_is("Concat")
        && declaring_type(method).is_some_and(|t| t.full_name_is(("System", "String")))
}

/// Property, event, operator and string concatenation sugar.
fn sugar(stmts: &mut [Stmt], types: &Types) {
    // Statements first: setters and event accessors.
    fn statements(list: &mut [Stmt]) {
        for s in list.iter_mut() {
            let StmtKind::Expr(Expr::Call {
                kind,
                method,
                this,
                args,
            }) = &s.kind
            else {
                s.blocks_mut(&mut |b| statements(b));
                continue;
            };
            if *kind == CallKind::New || !is_special_name(method) || args.is_empty() {
                continue;
            }
            let name = member_name(method);
            let (accessor, target, mut args) =
                (method.clone(), this.clone().map(strip_addr), args.clone());
            let value = args.pop().unwrap();
            let (op, event) = if let Some(e) = name.strip_prefix("add_") {
                (BinOp::Add, e)
            } else if let Some(e) = name.strip_prefix("remove_") {
                (BinOp::Sub, e)
            } else if let Some(prop) = name.strip_prefix("set_") {
                let prop = Expr::Property {
                    accessor,
                    name: prop.into(),
                    target,
                    args,
                };
                s.kind = StmtKind::Expr(Expr::assign(prop, value));
                continue;
            } else {
                continue;
            };
            if args.is_empty() {
                let event = Expr::Event {
                    accessor,
                    name: event.into(),
                    target,
                };
                s.kind = StmtKind::Expr(Expr::Compound(op, Box::new(event), Box::new(value)));
            }
        }
    }
    statements(stmts);
    walk_exprs_mut(stmts, &mut |e| {
        e.rewrite(&mut |x| {
            let Expr::Call {
                kind,
                method,
                this,
                args,
            } = x
            else {
                if let Expr::Conv(p, inner) = x {
                    if let Some(c) = fold_conv(*p, inner) {
                        *x = c;
                    }
                }
                return;
            };
            if *kind == CallKind::New {
                return;
            }
            if let Some(t) = this.take() {
                *this = Some(strip_addr(t));
            }
            let name = member_name(method);
            if is_special_name(method) {
                if let Some(prop) = name.strip_prefix("get_") {
                    *x = Expr::Property {
                        accessor: method.clone(),
                        name: prop.into(),
                        target: this.take(),
                        args: std::mem::take(args),
                    };
                    return;
                }
                if this.is_none() {
                    match (operator(&name), args.len()) {
                        (Some(Ok(op)), 2) => {
                            let b = args.pop().unwrap();
                            let a = args.pop().unwrap();
                            *x = Expr::binary(op, a, b);
                            return;
                        }
                        (Some(Err(op)), 1) => {
                            *x = Expr::Unary(op, Box::new(args.pop().unwrap()));
                            return;
                        }
                        _ if name == "op_Implicit" && args.len() == 1 => {
                            *x = args.pop().unwrap();
                            return;
                        }
                        _ => {}
                    }
                }
            }
            if is_string_concat(method) && this.is_none() {
                let parts: Vec<Expr> = match args.as_slice() {
                    [Expr::ArrayInit(_, items)] => items.clone(),
                    _ if args.len() >= 2 => args.clone(),
                    _ => return,
                };
                if !concat_reads_as_plus(method, &parts, types) {
                    return;
                }
                // `a + b + ...` nests one level per part.
                let deepest = parts.iter().map(Expr::depth).max().unwrap_or(0);
                if parts.len() + deepest > MAX_EXPRESSION_NESTING {
                    return;
                }
                let mut iter = parts.into_iter();
                let first = iter.next().unwrap();
                *x = iter.fold(first, |acc, p| Expr::binary(BinOp::Add, acc, p));
            }
        })
    });
}

/// Whether `string.Concat(parts)` means the same as `parts[0] + parts[1] +
/// ...`: the overload takes strings (or objects and the first `+` has a
/// string operand), not spans.
fn concat_reads_as_plus(method: &MemberToken, parts: &[Expr], types: &Types) -> bool {
    method
        .with_method_sig(|sig| concat_params_read_as_plus(sig, parts, types))
        .unwrap_or(false)
}

/// [`concat_reads_as_plus`] given the `Concat` overload's signature.
fn concat_params_read_as_plus(
    sig: &crate::dotnet::signature::MethodSig,
    parts: &[Expr],
    types: &Types,
) -> bool {
    let element = |t: &TypeSig| match t.unmodified() {
        TypeSig::SzArray(e) => e.unmodified().clone(),
        t => t.clone(),
    };
    let is_string = |e: &Expr| {
        types
            .of(e)
            .is_some_and(|t| *t.unmodified() == TypeSig::STRING)
    };
    let first_two = &parts[..parts.len().min(2)];
    if sig.params.iter().all(|p| element(p) == TypeSig::STRING) {
        first_two
            .iter()
            .any(|p| !matches!(p, Expr::Const(Const::Null)))
    } else if sig.params.iter().all(|p| element(p) == TypeSig::OBJECT) {
        first_two.iter().any(is_string)
    } else {
        false
    }
}

/// `(long)5` is `5L`.
fn fold_conv(p: PrimitiveType, inner: &Expr) -> Option<Expr> {
    let Expr::Const(Const::I4(v)) = inner else {
        return None;
    };
    Some(Expr::Const(match p {
        PrimitiveType::I8 => Const::I8(*v as i64),
        PrimitiveType::R8 => Const::R8(*v as f64),
        PrimitiveType::R4 => Const::R4(*v as f32),
        _ => return None,
    }))
}

/// Whether two expressions name the same storage.
fn same_place(a: &Expr, b: &Expr) -> bool {
    match (a, b) {
        (
            Expr::Property {
                name: n1,
                target: t1,
                args: a1,
                ..
            },
            Expr::Property {
                name: n2,
                target: t2,
                args: a2,
                ..
            },
        ) => {
            n1 == n2
                && t1 == t2
                && a1 == a2
                && t1.as_ref().is_none_or(|t| t.is_stable())
                && a1.iter().all(Expr::is_stable)
        }
        (
            Expr::Field {
                target: Some(t), ..
            },
            _,
        ) => a == b && t.is_stable(),
        (Expr::Elem(x, i), _) => a == b && x.is_stable() && i.is_stable(),
        (Expr::Deref(p), _) => a == b && p.is_stable(),
        (Expr::Local(_) | Expr::Arg(_) | Expr::Field { .. }, _) => a == b,
        _ => false,
    }
}

/// `x = x op y` into `x op= y`, and `x++` when `y` is 1.
fn compound_assignments(stmts: &mut [Stmt]) {
    fn rewrite(e: &mut Expr, statement: bool) {
        let Expr::Assign(target, value) = e else {
            return;
        };
        let Expr::Binary(op, a, b) = &**value else {
            return;
        };
        if op.is_comparison()
            || matches!(op, BinOp::AndAlso | BinOp::OrElse)
            || !same_place(target, a)
        {
            return;
        }
        if statement && matches!(op, BinOp::Add | BinOp::Sub) && **b == Expr::i4(1) {
            *e = Expr::IncDec {
                pre: false,
                inc: *op == BinOp::Add,
                target: target.clone(),
            };
        } else {
            *e = Expr::Compound(*op, target.clone(), b.clone());
        }
    }
    fn walk(list: &mut [Stmt]) {
        for s in list.iter_mut() {
            if let StmtKind::Expr(e) = &mut s.kind {
                rewrite(e, true);
            }
            if let StmtKind::For { step: Some(e), .. } = &mut s.kind {
                rewrite(e, true);
            }
            s.blocks_mut(&mut |b| walk(b));
        }
    }
    walk(stmts);
}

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

fn has_continue(stmts: &[Stmt]) -> bool {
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
fn loops(stmts: &mut Vec<Stmt>) {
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

/// A `void` method's final `return;` is implicit.
fn drop_trailing_return(stmts: &mut Vec<Stmt>) {
    if matches!(stmts.last().map(|s| &s.kind), Some(StmtKind::Return(None))) {
        stmts.pop();
    }
}

/// `if (c) return x; return false;` into `return c && x;` (and `||` for
/// `true`), and `if (c) return 1; return 2;` into `return c ? 1 : 2;`, as
/// C# compiles those returns.
fn bool_returns(stmts: &mut Vec<Stmt>, types: &Types) {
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
fn invert_continues(stmts: &mut [Stmt]) {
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

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::dotnet::{
        csharp::decompile::structure::tests::structured,
        entries::Method,
        il::{Instruction, Label, MethodBody, OpCode, Operand},
        md::streams::tables_stream::MethodFlags,
        signature::MethodSig,
    };

    fn run_on(body: &MethodBody, params: Vec<TypeSig>, ret: TypeSig) -> Vec<Stmt> {
        let mut stmts = structured(body, params.clone(), ret.clone());
        let m = Method::new(
            MethodFlags::Public | MethodFlags::Static,
            "M",
            MethodSig::new_static(ret, params),
        );
        let types = Types {
            method: &m,
            locals: &body.locals,
            temps: HashMap::new(),
        };
        run(&mut stmts, &types);
        stmts
    }

    fn br(op: OpCode, to: usize) -> Instruction {
        Instruction::new(op, Operand::Target(Label(to)))
    }

    #[test]
    fn for_loop_with_increment_and_compound_assignment() {
        // int s = 0; for (int i = 0; i < n; i++) s += i; return s;
        let body = MethodBody {
            locals: vec![TypeSig::INT32, TypeSig::INT32],
            instructions: vec![
                Instruction::ldc_i4(0),           // 0
                Instruction::stloc(0),            // 1
                Instruction::ldc_i4(0),           // 2
                Instruction::stloc(1),            // 3
                br(OpCode::Br, 13),               // 4
                Instruction::ldloc(0),            // 5
                Instruction::ldloc(1),            // 6
                Instruction::simple(OpCode::Add), // 7
                Instruction::stloc(0),            // 8
                Instruction::ldloc(1),            // 9
                Instruction::ldc_i4(1),           // 10
                Instruction::simple(OpCode::Add), // 11
                Instruction::stloc(1),            // 12
                Instruction::ldloc(1),            // 13
                Instruction::ldarg(0),            // 14
                br(OpCode::Blt, 5),               // 15
                Instruction::ldloc(0),            // 16
                Instruction::ret(),               // 17
            ],
            ..Default::default()
        };
        let stmts = run_on(&body, vec![TypeSig::INT32], TypeSig::INT32);
        let kinds: Vec<&StmtKind> = stmts.iter().map(|s| &s.kind).collect();
        assert_eq!(kinds.len(), 3, "{stmts:#?}");
        let StmtKind::For { step, body, .. } = kinds[1] else {
            panic!("{stmts:#?}")
        };
        assert_eq!(
            *step,
            Some(Expr::IncDec {
                pre: false,
                inc: true,
                target: Box::new(Expr::Local(1))
            })
        );
        assert_eq!(
            body[0].kind,
            StmtKind::Expr(Expr::Compound(
                BinOp::Add,
                Box::new(Expr::Local(0)),
                Box::new(Expr::Local(1))
            ))
        );
    }

    #[test]
    fn inlines_ternary_temp_and_return_local() {
        // int x = a ? 1 : 2; return x;
        let body = MethodBody {
            locals: vec![TypeSig::INT32],
            instructions: vec![
                Instruction::ldarg(0),
                br(OpCode::Brtrue, 4),
                Instruction::ldc_i4(2),
                br(OpCode::Br, 5),
                Instruction::ldc_i4(1),
                Instruction::stloc(0),
                Instruction::ldloc(0),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let stmts = run_on(&body, vec![TypeSig::BOOL], TypeSig::INT32);
        assert_eq!(stmts.len(), 1, "{stmts:#?}");
        assert_eq!(
            stmts[0].kind,
            StmtKind::Return(Some(Expr::Ternary(
                Box::new(Expr::Arg(0)),
                Box::new(Expr::i4(1)),
                Box::new(Expr::i4(2))
            )))
        );
    }

    #[test]
    fn bool_ternaries_become_logic() {
        // return a ? b : false;  =>  return a && b;
        let body = MethodBody {
            instructions: vec![
                Instruction::ldarg(0),
                br(OpCode::Brfalse, 4),
                Instruction::ldarg(1),
                br(OpCode::Br, 5),
                Instruction::ldc_i4(0),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let stmts = run_on(&body, vec![TypeSig::BOOL, TypeSig::BOOL], TypeSig::BOOL);
        assert_eq!(
            stmts[0].kind,
            StmtKind::Return(Some(Expr::binary(
                BinOp::AndAlso,
                Expr::Arg(0),
                Expr::Arg(1)
            )))
        );
    }
}
