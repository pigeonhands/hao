//! Property, event, operator and string-concatenation sugar, and compound
//! assignments.

use super::super::{
    ast::{
        walk_exprs_mut, BinOp, CallKind, Const, Expr, Stmt, StmtKind, UnOp, MAX_EXPRESSION_NESTING,
    },
    types::{declaring_type, member_name, Types},
};
use crate::dotnet::{
    il::MemberToken,
    md::streams::tables_stream::MethodFlags,
    signature::{PrimitiveType, TypeSig},
};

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
pub(super) fn sugar(stmts: &mut [Stmt], types: &Types) {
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
pub(super) fn compound_assignments(stmts: &mut [Stmt]) {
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
