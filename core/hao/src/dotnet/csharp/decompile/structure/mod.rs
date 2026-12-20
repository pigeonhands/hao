//! Stage 5: recovers control structures from the lifted blocks.
//!
//! First, on the block graph: empty `goto` blocks are threaded, and
//! conditional branches that only feed other branches collapse into `&&`,
//! `||` and `?:`. Then each exception region (the method, a `try` body, a
//! handler, a filter) is structured on its own graph, where a nested `try`
//! is one node. Per region: dominators (Cooper–Harvey–Kennedy), natural loops
//! from back edges, and a walk that places each node after the one that
//! dominates it, turning conditional branches into `if`/`else` around the
//! join, `switch` into cases, loops into `while (true)` with `break` and
//! `continue`, and anything left into labelled `goto`s. A cleanup pass then
//! shapes loops into `while (cond)` / `do while` and drops `else` after jumps.

mod graph;
mod regions;
mod structurer;

use std::collections::{HashMap, HashSet};

use super::ast::{ends_in_jump, walk_blocks_mut, BinOp, Const, Expr, Stmt, StmtKind};
use super::blocks::Cfg;
use super::stack::{BlockCode, Term};
use crate::dotnet::il::ExceptionHandler;

use regions::{Region, Regions};
use structurer::{Ctx, Structurer};
/// Whether following empty `goto` blocks from `from` comes back to `back_to`
/// (or loops anywhere), so threading through them would never end.
fn empty_goto_cycle(code: &[Option<BlockCode>], from: usize, back_to: usize) -> bool {
    let mut seen = HashSet::new();
    let mut at = from;
    loop {
        if at == back_to || !seen.insert(at) {
            return true;
        }
        match code.get(at) {
            Some(Some(block)) if block.stmts.is_empty() => match block.term {
                Term::Goto(next) => at = next,
                _ => return false,
            },
            _ => return false,
        }
    }
}

/// Threads empty `goto` blocks and collapses `&&`, `||` and `?:` in the
/// block graph.
fn simplify_blocks(code: &mut [Option<BlockCode>], regions: &Regions, entries: &HashSet<usize>) {
    let same = |a: usize, b: usize| regions.of_block[a] == regions.of_block[b];
    loop {
        let mut changed = false;
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); code.len()];
        for (b, c) in code.iter().enumerate() {
            if let Some(c) = c {
                for t in c.term.targets() {
                    if !preds[t].contains(&b) {
                        preds[t].push(b);
                    }
                }
            }
        }
        for b in 0..code.len() {
            let Some(block) = code[b].clone() else {
                continue;
            };
            // Jump threading.
            for t in block.term.targets() {
                if t == b || entries.contains(&t) || !same(b, t) {
                    continue;
                }
                let Some(Some(target)) = code.get(t) else {
                    continue;
                };
                if let (true, Term::Goto(u)) = (target.stmts.is_empty(), &target.term) {
                    let u = *u;
                    if u != t && same(t, u) && !empty_goto_cycle(code, u, t) {
                        if let Some(c) = code[b].as_mut() {
                            c.term.retarget(t, u);
                        }
                        changed = true;
                    }
                }
            }
            if changed {
                break;
            }
            let Some(block) = code[b].clone() else {
                continue;
            };
            let Term::Cond(c1, x, y) = block.term.clone() else {
                continue;
            };
            let only_from_b =
                |t: usize| t != b && preds[t] == [b] && same(b, t) && !entries.contains(&t);
            // c1 ? (t = a) : (t = b)  =>  t = c1 ? a : b
            if x != y && only_from_b(x) && only_from_b(y) {
                if let (Some(bx), Some(by)) = (&code[x], &code[y]) {
                    if let (
                        [Stmt {
                            kind: StmtKind::Expr(Expr::Assign(tx, vx)),
                            ..
                        }],
                        [Stmt {
                            kind: StmtKind::Expr(Expr::Assign(ty, vy)),
                            ..
                        }],
                        Term::Goto(jx),
                        Term::Goto(jy),
                    ) = (bx.stmts.as_slice(), by.stmts.as_slice(), &bx.term, &by.term)
                    {
                        let value = Expr::Ternary(Box::new(c1.clone()), vx.clone(), vy.clone());
                        if tx == ty
                            && jx == jy
                            && matches!(**tx, Expr::Temp(_))
                            && value.within_nesting_limit()
                        {
                            let target = (**tx).clone();
                            let j = *jx;
                            let c = code[b].as_mut().unwrap();
                            c.stmts.push(Stmt::new(
                                StmtKind::Expr(Expr::assign(target, value)),
                                Some(c.term_il.clone()),
                            ));
                            c.term = Term::Goto(j);
                            code[x] = None;
                            code[y] = None;
                            changed = true;
                            break;
                        }
                    }
                }
            }
            // Short-circuit conditions.
            let cond_only = |t: usize| -> Option<(Expr, usize, usize)> {
                let block = code[t].as_ref()?;
                match (&block.term, block.stmts.is_empty()) {
                    (Term::Cond(c, a, b), true) => Some((c.clone(), *a, *b)),
                    _ => None,
                }
            };
            let and = |a: Expr, b: Expr| Expr::binary(BinOp::AndAlso, a, b);
            let or = |a: Expr, b: Expr| Expr::binary(BinOp::OrElse, a, b);
            let mut merged = None;
            if only_from_b(x) {
                if let Some((c2, x2, y2)) = cond_only(x) {
                    if y2 == y {
                        merged = Some((x, Term::Cond(and(c1.clone(), c2), x2, y)));
                    } else if x2 == y {
                        merged = Some((x, Term::Cond(and(c1.clone(), c2.not()), y2, y)));
                    }
                }
            }
            if merged.is_none() && only_from_b(y) {
                if let Some((c2, x2, y2)) = cond_only(y) {
                    if x2 == x {
                        merged = Some((y, Term::Cond(or(c1.clone(), c2), x, y2)));
                    } else if y2 == x {
                        merged = Some((y, Term::Cond(or(c1, c2.not()), x, x2)));
                    }
                }
            }
            let merged = merged.filter(|(_, term)| match term {
                Term::Cond(c, ..) => c.within_nesting_limit(),
                _ => true,
            });
            if let Some((gone, term)) = merged {
                let c = code[b].as_mut().unwrap();
                c.term = term;
                if let Some(g) = &code[gone] {
                    let end = g.term_il.end;
                    let c = code[b].as_mut().unwrap();
                    c.term_il.end = c.term_il.end.max(end);
                }
                code[gone] = None;
                changed = true;
                break;
            }
        }
        if !changed {
            return;
        }
    }
}

/// Structures the lifted blocks of a body into statements.
pub(crate) fn structure(
    blocks: Vec<Option<BlockCode>>,
    cfg: &Cfg,
    handlers: &[ExceptionHandler],
) -> Result<Vec<Stmt>, String> {
    let regions = Regions::build(handlers, cfg)?;
    let mut entries: HashSet<usize> = HashSet::new();
    entries.insert(0);
    for g in &regions.groups {
        entries.insert(cfg.block_of[g.try_range.0]);
        for c in &g.clauses {
            entries.insert(cfg.block_of[c.handler.0]);
            if let Some(f) = c.filter {
                entries.insert(cfg.block_of[f.0]);
            }
        }
    }
    let mut code = blocks;
    simplify_blocks(&mut code, &regions, &entries);
    let n = code.len();
    let placed_groups = vec![false; regions.groups.len()];
    let try_entries = regions
        .groups
        .iter()
        .map(|g| cfg.block_of[g.try_range.0])
        .collect();
    let mut s = Structurer {
        code,
        regions,
        cfg,
        placed: vec![false; n],
        placed_groups,
        try_entries,
        labels: HashSet::new(),
        graphs: HashMap::new(),
        nesting: 0,
        too_deep: false,
    };
    let mut stmts = s.region(Region::Root, &Ctx::default());
    if s.too_deep {
        return Err(super::ast::too_deep(
            "statement",
            super::ast::MAX_STATEMENT_NESTING,
        ));
    }
    let mut gotos = HashSet::new();
    goto_targets(&stmts, &mut gotos);
    cleanup(&mut stmts, &gotos);
    Ok(stmts)
}

/// The offsets every `goto` left in `stmts` jumps to.
fn goto_targets(stmts: &[Stmt], out: &mut HashSet<u32>) {
    for s in stmts {
        if let StmtKind::Goto(offset) = s.kind {
            out.insert(offset);
        }
        s.blocks(&mut |b| goto_targets(b, out));
    }
}

/// Drops unused labels, `else` after jumps and empty arms, and shapes loops.
pub(crate) fn cleanup(stmts: &mut Vec<Stmt>, gotos: &HashSet<u32>) {
    walk_blocks_mut(stmts, &mut |list| {
        list.retain(|s| !matches!(s.kind, StmtKind::Label(l) if !gotos.contains(&l)));
    });
    for _ in 0..4 {
        walk_blocks_mut(stmts, &mut |list| {
            let mut i = 0;
            while i < list.len() {
                tidy_if(list, i);
                shape_loop(&mut list[i]);
                i += 1;
            }
        });
    }
}

fn is_single_jump(stmts: &[Stmt]) -> bool {
    matches!(stmts, [s] if s.is_jump())
}

/// Normalizes the `if` at `list[i]`: no empty `then`, no `else` after a jump.
fn tidy_if(list: &mut Vec<Stmt>, i: usize) {
    let StmtKind::If(..) = &list[i].kind else {
        return;
    };
    let il = list[i].il.clone();
    let StmtKind::If(mut cond, mut then, mut els) =
        std::mem::replace(&mut list[i].kind, StmtKind::Break)
    else {
        unreachable!()
    };
    if then.is_empty() && els.is_empty() {
        if !cond.is_pure() {
            list[i].kind = StmtKind::Expr(cond);
        } else {
            list.remove(i);
        }
        return;
    }
    if then.is_empty() {
        std::mem::swap(&mut then, &mut els);
        cond = cond.not();
    }
    let mut after = Vec::new();
    if !els.is_empty() {
        if is_single_jump(&els) && !is_single_jump(&then) {
            // if (c) { A } else { break; }  =>  if (!c) { break; } A
            after = std::mem::take(&mut then);
            std::mem::swap(&mut then, &mut els);
            cond = cond.not();
        } else if ends_in_jump(&then) {
            after = std::mem::take(&mut els);
        }
    }
    list[i] = Stmt::new(StmtKind::If(cond, then, els), il);
    list.splice(i + 1..i + 1, after);
}

/// Whether `stmts` has a `continue` for the loop they're the body of.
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

/// `while (true)` into `while (c)` or `do { } while (c)` where the shape allows.
fn shape_loop(stmt: &mut Stmt) {
    let StmtKind::While(Expr::Const(Const::Bool(true)), body) = &mut stmt.kind else {
        return;
    };
    // while (true) { if (c) break; rest }  =>  while (!c) { rest }
    if let Some(Stmt {
        kind: StmtKind::If(c, then, els),
        ..
    }) = body.first()
    {
        if els.is_empty()
            && matches!(
                then.as_slice(),
                [Stmt {
                    kind: StmtKind::Break,
                    ..
                }]
            )
        {
            let cond = c.clone().not();
            let mut rest: Vec<Stmt> = body.drain(1..).collect();
            if matches!(rest.last().map(|s| &s.kind), Some(StmtKind::Continue)) {
                rest.pop();
            }
            stmt.kind = StmtKind::While(cond, rest);
            return;
        }
    }
    // { ...; if (c) continue; break; }  =>  do { ... } while (c);
    let n = body.len();
    if n >= 2 {
        if let (StmtKind::If(c, then, els), StmtKind::Break) =
            (&body[n - 2].kind, &body[n - 1].kind)
        {
            if els.is_empty()
                && matches!(
                    then.as_slice(),
                    [Stmt {
                        kind: StmtKind::Continue,
                        ..
                    }]
                )
                && !has_continue(&body[..n - 2])
            {
                let cond = c.clone();
                let rest: Vec<Stmt> = body.drain(..n - 2).collect();
                stmt.kind = StmtKind::DoWhile(rest, cond);
                return;
            }
        }
    }
    if matches!(body.last().map(|s| &s.kind), Some(StmtKind::Continue)) {
        body.pop();
    }
    // { ...; if (c) break; }  =>  do { ... } while (!c);
    let n = body.len();
    if n >= 1 {
        if let StmtKind::If(c, then, els) = &body[n - 1].kind {
            if els.is_empty()
                && matches!(
                    then.as_slice(),
                    [Stmt {
                        kind: StmtKind::Break,
                        ..
                    }]
                )
                && !has_continue(&body[..n - 1])
            {
                let cond = c.clone().not();
                let rest: Vec<Stmt> = body.drain(..n - 1).collect();
                stmt.kind = StmtKind::DoWhile(rest, cond);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::dotnet::{
        csharp::decompile::{normalize::normalize, stack::lift},
        entries::Method,
        il::{instruction_offsets, HandlerKind, Instruction, Label, MethodBody, OpCode, Operand},
        md::streams::tables_stream::MethodFlags,
        signature::{MethodSig, TypeSig},
    };

    pub(crate) fn structured(body: &MethodBody, params: Vec<TypeSig>, ret: TypeSig) -> Vec<Stmt> {
        let m = Method::new(
            MethodFlags::Public | MethodFlags::Static,
            "M",
            MethodSig::new_static(ret, params),
        );
        let insns = normalize(&body.instructions);
        let cfg = Cfg::build(&insns, &body.exception_handlers).unwrap();
        let offsets = instruction_offsets(&body.instructions);
        let lifted = lift(&m, body, &insns, &cfg, &offsets).unwrap();
        structure(lifted.blocks, &cfg, &body.exception_handlers).unwrap()
    }

    fn br(op: OpCode, to: usize) -> Instruction {
        Instruction::new(op, Operand::Target(Label(to)))
    }

    fn kinds(stmts: &[Stmt]) -> Vec<&StmtKind> {
        stmts.iter().map(|s| &s.kind).collect()
    }

    #[test]
    fn if_else_with_join() {
        // int x; if (a) x = 1; else x = 2; return x;
        let body = MethodBody {
            locals: vec![TypeSig::INT32],
            instructions: vec![
                Instruction::ldarg(0),
                br(OpCode::Brfalse, 5),
                Instruction::ldc_i4(1),
                Instruction::stloc(0),
                br(OpCode::Br, 7),
                Instruction::ldc_i4(2),
                Instruction::stloc(0),
                Instruction::ldloc(0),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let stmts = structured(&body, vec![TypeSig::BOOL], TypeSig::INT32);
        let k = kinds(&stmts);
        assert_eq!(k.len(), 2, "{stmts:#?}");
        let StmtKind::If(cond, then, els) = k[0] else {
            panic!("{stmts:#?}")
        };
        assert_eq!(*cond, Expr::Arg(0));
        assert_eq!(
            then[0].kind,
            StmtKind::Expr(Expr::assign(Expr::Local(0), Expr::i4(1)))
        );
        assert_eq!(
            els[0].kind,
            StmtKind::Expr(Expr::assign(Expr::Local(0), Expr::i4(2)))
        );
        assert_eq!(*k[1], StmtKind::Return(Some(Expr::Local(0))));
    }

    #[test]
    fn while_loop_from_bottom_test() {
        // int i = 0; while (i < n) i = i + 1; return i;   (C#'s `br cond` shape)
        let body = MethodBody {
            locals: vec![TypeSig::INT32],
            instructions: vec![
                Instruction::ldc_i4(0),           // 0
                Instruction::stloc(0),            // 1
                br(OpCode::Br, 7),                // 2
                Instruction::ldloc(0),            // 3
                Instruction::ldc_i4(1),           // 4
                Instruction::simple(OpCode::Add), // 5
                Instruction::stloc(0),            // 6
                Instruction::ldloc(0),            // 7
                Instruction::ldarg(0),            // 8
                br(OpCode::Blt, 3),               // 9
                Instruction::ldloc(0),            // 10
                Instruction::ret(),               // 11
            ],
            ..Default::default()
        };
        let stmts = structured(&body, vec![TypeSig::INT32], TypeSig::INT32);
        let k = kinds(&stmts);
        assert_eq!(k.len(), 3, "{stmts:#?}");
        let StmtKind::While(cond, loop_body) = k[1] else {
            panic!("{stmts:#?}")
        };
        assert_eq!(*cond, Expr::binary(BinOp::Lt, Expr::Local(0), Expr::Arg(0)));
        assert_eq!(loop_body.len(), 1);
        assert_eq!(*k[2], StmtKind::Return(Some(Expr::Local(0))));
    }

    #[test]
    fn do_while_and_short_circuit() {
        // do { i = i + 1; } while (i < 10 && a); return i;
        let body = MethodBody {
            locals: vec![TypeSig::INT32],
            instructions: vec![
                Instruction::ldloc(0),            // 0
                Instruction::ldc_i4(1),           // 1
                Instruction::simple(OpCode::Add), // 2
                Instruction::stloc(0),            // 3
                Instruction::ldloc(0),            // 4
                Instruction::ldc_i4(10),          // 5
                br(OpCode::Bge, 9),               // 6
                Instruction::ldarg(0),            // 7
                br(OpCode::Brtrue, 0),            // 8
                Instruction::ldloc(0),            // 9
                Instruction::ret(),               // 10
            ],
            ..Default::default()
        };
        let stmts = structured(&body, vec![TypeSig::BOOL], TypeSig::INT32);
        let k = kinds(&stmts);
        let StmtKind::DoWhile(loop_body, cond) = k[0] else {
            panic!("{stmts:#?}")
        };
        assert_eq!(loop_body.len(), 1);
        assert_eq!(
            *cond,
            Expr::binary(
                BinOp::AndAlso,
                Expr::binary(BinOp::Lt, Expr::Local(0), Expr::i4(10)),
                Expr::Arg(0)
            )
        );
    }

    #[test]
    fn ternary_from_stack_temps() {
        // return a ? 1 : 2;
        let body = MethodBody {
            instructions: vec![
                Instruction::ldarg(0),
                br(OpCode::Brtrue, 4),
                Instruction::ldc_i4(2),
                br(OpCode::Br, 5),
                Instruction::ldc_i4(1),
                Instruction::ret(),
            ],
            ..Default::default()
        };
        let stmts = structured(&body, vec![TypeSig::BOOL], TypeSig::INT32);
        let k = kinds(&stmts);
        assert_eq!(
            *k[0],
            StmtKind::Expr(Expr::assign(
                Expr::Temp(0),
                Expr::Ternary(
                    Box::new(Expr::Arg(0)),
                    Box::new(Expr::i4(1)),
                    Box::new(Expr::i4(2))
                )
            ))
        );
        assert_eq!(*k[1], StmtKind::Return(Some(Expr::Temp(0))));
    }

    #[test]
    fn switch_cases_and_default() {
        // switch (a) { case 0: return 10; case 1: return 20; default: return -1; }
        let body = MethodBody {
            instructions: vec![
                Instruction::ldarg(0), // 0
                Instruction::new(OpCode::Switch, Operand::Switch(vec![Label(3), Label(5)])), // 1
                br(OpCode::Br, 7),     // 2
                Instruction::ldc_i4(10), // 3
                Instruction::ret(),    // 4
                Instruction::ldc_i4(20), // 5
                Instruction::ret(),    // 6
                Instruction::ldc_i4(-1), // 7
                Instruction::ret(),    // 8
            ],
            ..Default::default()
        };
        let stmts = structured(&body, vec![TypeSig::INT32], TypeSig::INT32);
        let StmtKind::Switch(value, cases) = &stmts[0].kind else {
            panic!("{stmts:#?}")
        };
        assert_eq!(*value, Expr::Arg(0));
        let labels: Vec<&[Option<i64>]> = cases.iter().map(|c| c.labels.as_slice()).collect();
        assert_eq!(labels, [&[Some(0)][..], &[Some(1)], &[None]]);
        assert_eq!(cases[2].body[0].kind, StmtKind::Return(Some(Expr::i4(-1))));
    }

    #[test]
    fn try_catch_finally() {
        // try { try { f = 1; } catch (Exception e) { f = 2; } } finally { f = 3; } return;
        use crate::dotnet::entries::{Entry, TypeDefOrRef, TypeRef};
        let exception = TypeDefOrRef::TypeRef(Entry::new(TypeRef {
            namespace: "System".into(),
            name: "Exception".into(),
            ..Default::default()
        }));
        let body = MethodBody {
            locals: vec![TypeSig::INT32, TypeSig::OBJECT],
            instructions: vec![
                Instruction::ldc_i4(1),                  // 0 try
                Instruction::stloc(0),                   // 1
                br(OpCode::Leave, 6),                    // 2
                Instruction::stloc(1),                   // 3 catch
                Instruction::ldc_i4(2),                  // 4
                br(OpCode::Leave_S, 6),                  // 5 (stloc 0 omitted for brevity)
                br(OpCode::Leave, 10),                   // 6
                Instruction::ldc_i4(3),                  // 7 finally
                Instruction::stloc(0),                   // 8
                Instruction::simple(OpCode::Endfinally), // 9
                Instruction::ret(),                      // 10
            ],
            exception_handlers: vec![
                ExceptionHandler {
                    kind: HandlerKind::Catch(exception),
                    try_start: Label(0),
                    try_end: Label(3),
                    handler_start: Label(3),
                    handler_end: Label(6),
                },
                ExceptionHandler {
                    kind: HandlerKind::Finally,
                    try_start: Label(0),
                    try_end: Label(7),
                    handler_start: Label(7),
                    handler_end: Label(10),
                },
            ],
            ..Default::default()
        };
        // The catch leaves a value on the stack at `leave`, which empties it.
        let stmts = structured(&body, vec![], TypeSig::VOID);
        let StmtKind::Try {
            body: outer,
            catches,
            finally,
            ..
        } = &stmts[0].kind
        else {
            panic!("{stmts:#?}")
        };
        assert!(catches.is_empty());
        assert_eq!(finally.as_ref().unwrap().len(), 1);
        let StmtKind::Try { catches, .. } = &outer[0].kind else {
            panic!("{stmts:#?}")
        };
        assert_eq!(catches.len(), 1);
        assert_eq!(catches[0].var, Some(Expr::Local(1)));
        assert_eq!(stmts.len(), 2);
    }
}
