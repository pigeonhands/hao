//! Stage 5's core: structures each exception region's graph into statements.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use super::super::ast::{
    ends_in_jump, walk_exprs, BinOp, Case, Catch, Const, Expr, Stmt, StmtKind,
    MAX_STATEMENT_NESTING,
};
use super::super::blocks::Cfg;
use super::super::stack::{BlockCode, Term};
use super::graph::{Graph, NodeKind, Tgt};
use super::regions::{Region, Regions};
use crate::dotnet::il::{HandlerKind, MemberToken};

/// What the walk is inside of.
#[derive(Clone, Default)]
pub(super) struct Ctx {
    /// A node the walk must stop at: the join of an enclosing `if`/`switch`.
    stop: Option<usize>,
    /// The innermost loop of this region: header node and body.
    loop_header: Option<usize>,
    loop_body: Option<Rc<Vec<bool>>>,
    /// Jumping to this block is `continue`.
    continue_block: Option<usize>,
    /// Jumping to this block is `break`.
    break_block: Option<usize>,
}

pub(super) struct Structurer<'a> {
    pub(super) code: Vec<Option<BlockCode>>,
    pub(super) regions: Regions,
    pub(super) cfg: &'a Cfg,
    pub(super) placed: Vec<bool>,
    pub(super) placed_groups: Vec<bool>,
    /// First blocks of `try` bodies, labelled before the `try` instead.
    pub(super) try_entries: HashSet<usize>,
    /// Blocks that a `goto` targets.
    pub(super) labels: HashSet<usize>,
    pub(super) graphs: HashMap<Region, Rc<Graph>>,
    /// How many constructs the walk is inside of.
    pub(super) nesting: usize,
    /// Set when `nesting` passed [`MAX_STATEMENT_NESTING`] and the walk gave up.
    pub(super) too_deep: bool,
}

impl Structurer<'_> {
    fn is_placed(&self, g: &Graph, n: usize) -> bool {
        match g.nodes[n] {
            NodeKind::Block(b) => self.placed[b],
            NodeKind::Group(gid) => self.placed_groups[gid],
        }
    }

    pub(super) fn offset(&self, b: usize) -> u32 {
        self.code[b].as_ref().map_or(0, |c| c.offset)
    }

    fn region_entry(&self, r: Region) -> usize {
        let insn = match r {
            Region::Root => 0,
            Region::Try(g) => self.regions.groups[g].try_range.0,
            Region::Handler(g, c) => self.regions.groups[g].clauses[c].handler.0,
            Region::Filter(g, c) => self.regions.groups[g].clauses[c].filter.map_or(0, |f| f.0),
        };
        self.cfg.block_of[insn]
    }

    fn graph(&mut self, r: Region) -> Rc<Graph> {
        if let Some(g) = self.graphs.get(&r) {
            return g.clone();
        }
        let mut nodes = Vec::new();
        let mut index: HashMap<NodeKind, usize> = HashMap::new();
        for b in 0..self.code.len() {
            if self.code[b].is_none() {
                continue;
            }
            if let Some(node) = self.regions.node_in(r, b) {
                index.entry(node).or_insert_with(|| {
                    nodes.push(node);
                    nodes.len() - 1
                });
            }
        }
        let entry_block = |node: &NodeKind| match *node {
            NodeKind::Block(b) => b,
            NodeKind::Group(g) => self.cfg.block_of[self.regions.groups[g].try_range.0],
        };
        let entry_blocks: Vec<usize> = nodes.iter().map(entry_block).collect();
        let mut succs = vec![Vec::new(); nodes.len()];
        let mut preds = vec![Vec::new(); nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            let targets: Vec<usize> = match *node {
                NodeKind::Block(b) => self.code[b]
                    .as_ref()
                    .map_or(Vec::new(), |c| c.term.targets()),
                NodeKind::Group(g) => {
                    let mut out = Vec::new();
                    for (b, code) in self.code.iter().enumerate() {
                        let Some(code) = code else { continue };
                        if !self.regions.in_group(b, g) {
                            continue;
                        }
                        for t in code.term.targets() {
                            if !self.regions.in_group(t, g) && !out.contains(&t) {
                                out.push(t);
                            }
                        }
                    }
                    out.sort_by_key(|&t| self.offset(t));
                    out
                }
            };
            for t in targets {
                let tgt = match self.regions.node_in(r, t).and_then(|n| index.get(&n)) {
                    Some(&n) => Tgt::Node(n),
                    None => Tgt::Exit(t),
                };
                if !succs[i].contains(&tgt) {
                    succs[i].push(tgt);
                }
                if let Tgt::Node(n) = tgt {
                    if !preds[n].contains(&i) {
                        preds[n].push(i);
                    }
                }
            }
        }
        let entry_b = self.region_entry(r);
        let entry = self
            .regions
            .node_in(r, entry_b)
            .and_then(|n| index.get(&n).copied())
            .unwrap_or(0);
        let mut graph = Graph {
            nodes,
            entry_block: entry_blocks,
            succs,
            preds,
            entry,
            rpo_index: Vec::new(),
            idom: Vec::new(),
            loops: HashMap::new(),
        };
        if !graph.nodes.is_empty() {
            graph.compute();
        }
        let graph = Rc::new(graph);
        self.graphs.insert(r, graph.clone());
        graph
    }

    /// A block that only returns or rethrows, worth repeating instead of a `goto`.
    fn trivial_exit(&self, b: usize) -> Option<Stmt> {
        let code = self.code.get(b)?.as_ref()?;
        if !code.stmts.is_empty() {
            return None;
        }
        let kind = match &code.term {
            Term::Return(None) => StmtKind::Return(None),
            Term::Return(Some(e)) if e.is_stable() => StmtKind::Return(Some(e.clone())),
            Term::Throw(None) => StmtKind::Throw(None),
            _ => return None,
        };
        Some(Stmt::new(kind, Some(code.term_il.clone())))
    }

    /// A jump to block `b` that isn't the next statement.
    fn jump(&mut self, b: usize, ctx: &Ctx, out: &mut Vec<Stmt>) {
        if ctx.continue_block == Some(b) {
            out.push(Stmt::bare(StmtKind::Continue));
        } else if ctx.break_block == Some(b) {
            out.push(Stmt::bare(StmtKind::Break));
        } else if let Some(stmt) = self.trivial_exit(b) {
            out.push(stmt);
        } else {
            self.labels.insert(b);
            out.push(Stmt::bare(StmtKind::Goto(self.offset(b))));
        }
    }

    /// Goes from node `from` to `to`: returns the node to place next, or
    /// writes the jump and returns `None`.
    fn advance(
        &mut self,
        g: &Graph,
        from: usize,
        to: Tgt,
        ctx: &Ctx,
        out: &mut Vec<Stmt>,
    ) -> Option<usize> {
        let t = match to {
            Tgt::Exit(b) => {
                self.jump(b, ctx, out);
                return None;
            }
            Tgt::Node(t) => t,
        };
        let tb = g.entry_block[t];
        if ctx.stop == Some(t) {
            return None;
        }
        if ctx.continue_block == Some(tb) || ctx.break_block == Some(tb) {
            self.jump(tb, ctx, out);
            return None;
        }
        if ctx.loop_body.as_ref().is_some_and(|body| !body[t]) || self.is_placed(g, t) {
            self.jump(tb, ctx, out);
            return None;
        }
        let ready = g.idom[t] == from || g.forward_preds(t).all(|p| self.is_placed(g, p));
        let shared_exit = g.forward_preds(t).count() > 1 && self.trivial_exit(tb).is_some();
        if ready && !shared_exit {
            Some(t)
        } else {
            self.jump(tb, ctx, out);
            None
        }
    }

    /// The join of a branch at `n`: a node `n` dominates that more than one
    /// path reaches.
    fn follow(&self, g: &Graph, n: usize, ctx: &Ctx) -> Option<usize> {
        (0..g.nodes.len())
            .filter(|&x| x != n && g.reachable(x) && g.idom[x] == n)
            .filter(|&x| ctx.loop_body.as_ref().is_none_or(|b| b[x]))
            .filter(|&x| Some(x) != ctx.loop_header)
            .filter(|&x| g.forward_preds(x).count() > 1)
            .filter(|&x| !self.is_placed(g, x))
            .min_by_key(|&x| g.rpo_index[x])
    }

    /// Places nodes from `start` until a jump or `ctx.stop`.
    fn chain(&mut self, g: &Rc<Graph>, start: usize, ctx: &Ctx, out: &mut Vec<Stmt>) {
        if self.nesting >= MAX_STATEMENT_NESTING {
            self.too_deep = true;
            return;
        }
        self.nesting += 1;
        self.chain_nodes(g, start, ctx, out);
        self.nesting -= 1;
    }

    fn chain_nodes(&mut self, g: &Rc<Graph>, start: usize, ctx: &Ctx, out: &mut Vec<Stmt>) {
        let mut cur = start;
        loop {
            if ctx.stop == Some(cur) {
                return;
            }
            let block = g.entry_block[cur];
            if self.is_placed(g, cur) {
                self.jump(block, ctx, out);
                return;
            }
            if g.loops.contains_key(&cur) && ctx.loop_header != Some(cur) {
                match self.place_loop(g, cur, ctx, out) {
                    Some(next) => {
                        cur = next;
                        continue;
                    }
                    None => return,
                }
            }
            match g.nodes[cur] {
                NodeKind::Block(b) => self.placed[b] = true,
                NodeKind::Group(gid) => self.placed_groups[gid] = true,
            }
            if matches!(g.nodes[cur], NodeKind::Group(_)) || !self.try_entries.contains(&block) {
                out.push(Stmt::bare(StmtKind::Label(self.offset(block))));
            }
            let next = match g.nodes[cur] {
                NodeKind::Group(gid) => self.place_try(g, cur, gid, ctx, out),
                NodeKind::Block(b) => self.place_block(g, cur, b, ctx, out),
            };
            match next {
                Some(n) => cur = n,
                None => return,
            }
        }
    }

    fn place_loop(
        &mut self,
        g: &Rc<Graph>,
        h: usize,
        ctx: &Ctx,
        out: &mut Vec<Stmt>,
    ) -> Option<usize> {
        let body = g.loops[&h].clone();
        // Prefer the header's or a latch's exit as the follow; else the most used exit.
        let mut exits: Vec<(Tgt, usize)> = Vec::new();
        for n in (0..g.nodes.len()).filter(|&n| body[n]) {
            for &t in &g.succs[n] {
                let outside = match t {
                    Tgt::Node(x) => !body[x],
                    Tgt::Exit(_) => true,
                };
                if outside {
                    match exits.iter_mut().find(|(e, _)| *e == t) {
                        Some((_, count)) => *count += 1,
                        None => exits.push((t, 1)),
                    }
                }
            }
        }
        let preferred = g.succs[h]
            .iter()
            .chain(
                g.preds[h]
                    .iter()
                    .filter(|&&p| body[p])
                    .flat_map(|&p| g.succs[p].iter()),
            )
            .find(|t| exits.iter().any(|(e, _)| e == *t))
            .copied();
        let follow = preferred.or_else(|| {
            exits
                .iter()
                .max_by_key(|(t, count)| (*count, std::cmp::Reverse(self.tgt_offset(g, *t))))
                .map(|(t, _)| *t)
        });
        let follow_block = follow.map(|t| match t {
            Tgt::Node(n) => g.entry_block[n],
            Tgt::Exit(b) => b,
        });
        let inner = Ctx {
            stop: None,
            loop_header: Some(h),
            loop_body: Some(body),
            continue_block: Some(g.entry_block[h]),
            break_block: follow_block,
        };
        let mut stmts = Vec::new();
        self.chain(g, h, &inner, &mut stmts);
        out.push(Stmt::bare(StmtKind::While(
            Expr::Const(Const::Bool(true)),
            stmts,
        )));
        match follow? {
            Tgt::Node(f) => {
                if ctx.stop == Some(f) {
                    return None;
                }
                let fb = g.entry_block[f];
                if self.is_placed(g, f)
                    || ctx.continue_block == Some(fb)
                    || ctx.break_block == Some(fb)
                    || ctx.loop_body.as_ref().is_some_and(|b| !b[f])
                {
                    self.jump(fb, ctx, out);
                    None
                } else {
                    Some(f)
                }
            }
            Tgt::Exit(b) => {
                self.jump(b, ctx, out);
                None
            }
        }
    }

    fn tgt_offset(&self, g: &Graph, t: Tgt) -> u32 {
        match t {
            Tgt::Node(n) => self.offset(g.entry_block[n]),
            Tgt::Exit(b) => self.offset(b),
        }
    }

    fn tgt_of(&self, g: &Graph, n: usize, b: usize) -> Tgt {
        g.succs[n]
            .iter()
            .copied()
            .find(|t| match *t {
                Tgt::Node(x) => g.entry_block[x] == b,
                Tgt::Exit(x) => x == b,
            })
            .unwrap_or(Tgt::Exit(b))
    }

    /// The statements for one arm of a branch from `n` to block `b`.
    fn arm(&mut self, g: &Rc<Graph>, n: usize, b: usize, ctx: &Ctx) -> Vec<Stmt> {
        let mut out = Vec::new();
        let t = self.tgt_of(g, n, b);
        if let Some(next) = self.advance(g, n, t, ctx, &mut out) {
            self.chain(g, next, ctx, &mut out);
        }
        out
    }

    fn place_block(
        &mut self,
        g: &Rc<Graph>,
        n: usize,
        b: usize,
        ctx: &Ctx,
        out: &mut Vec<Stmt>,
    ) -> Option<usize> {
        let code = self.code[b].as_ref()?;
        out.extend(code.stmts.iter().cloned());
        let il = Some(code.term_il.clone());
        match code.term.clone() {
            Term::Goto(t) | Term::Leave(t) => {
                let t = self.tgt_of(g, n, t);
                self.advance(g, n, t, ctx, out)
            }
            exit @ (Term::Return(_)
            | Term::Throw(_)
            | Term::EndFinally
            | Term::EndFilter(_)
            | Term::End) => {
                place_exit(exit, il, out);
                None
            }
            Term::Cond(cond, yes, no) => self.place_if(g, n, cond, (yes, no), il, ctx, out),
            Term::Switch(value, targets, default) => {
                self.place_switch(g, n, value, (targets, default), il, ctx, out)
            }
        }
    }

    /// An `if` for a conditional branch from node `n`. Kept out of
    /// `place_block` so the frame repeated per nesting level stays small.
    #[allow(clippy::too_many_arguments)]
    fn place_if(
        &mut self,
        g: &Rc<Graph>,
        n: usize,
        cond: Expr,
        (yes, no): (usize, usize),
        il: Option<std::ops::Range<u32>>,
        ctx: &Ctx,
        out: &mut Vec<Stmt>,
    ) -> Option<usize> {
        let follow = self.follow(g, n, ctx);
        let inner = Ctx {
            stop: follow.or(ctx.stop),
            ..ctx.clone()
        };
        // The arm earlier in the IL goes first.
        let (first, second, cond) = if self.offset(no) < self.offset(yes) {
            (no, yes, cond.not())
        } else {
            (yes, no, cond)
        };
        let then = self.arm(g, n, first, &inner);
        let els = self.arm(g, n, second, &inner);
        out.push(Stmt::new(StmtKind::If(cond, then, els), il));
        self.after_construct(g, follow, ctx)
    }

    /// A `switch` from node `n`.
    #[allow(clippy::too_many_arguments)]
    fn place_switch(
        &mut self,
        g: &Rc<Graph>,
        n: usize,
        value: Expr,
        (targets, default): (Vec<usize>, usize),
        il: Option<std::ops::Range<u32>>,
        ctx: &Ctx,
        out: &mut Vec<Stmt>,
    ) -> Option<usize> {
        let follow = self.follow(g, n, ctx);
        let follow_block = follow.map(|f| g.entry_block[f]);
        let inner = Ctx {
            stop: follow.or(ctx.stop),
            break_block: follow_block,
            ..ctx.clone()
        };
        let (value, base) = match value {
            Expr::Binary(BinOp::Sub, e, k) => match *k {
                Expr::Const(Const::I4(k)) => (*e, k as i64),
                k => (Expr::binary(BinOp::Sub, *e, k), 0),
            },
            v => (v, 0),
        };
        let mut groups: Vec<(usize, Vec<Option<i64>>)> = Vec::new();
        for (i, &t) in targets.iter().enumerate() {
            let label = Some(i as i64 + base);
            match groups.iter_mut().find(|(x, _)| *x == t) {
                Some((_, labels)) => labels.push(label),
                None => groups.push((t, vec![label])),
            }
        }
        if follow_block != Some(default) {
            match groups.iter_mut().find(|(x, _)| *x == default) {
                Some((_, labels)) => labels.push(None),
                None => groups.push((default, vec![None])),
            }
        }
        groups.sort_by_key(|(t, _)| self.offset(*t));
        let mut cases = Vec::new();
        for (t, labels) in groups {
            let mut body = self.arm(g, n, t, &inner);
            if !ends_in_jump(&body) {
                body.push(Stmt::bare(StmtKind::Break));
            }
            cases.push(Case { labels, body });
        }
        out.push(Stmt::new(StmtKind::Switch(value, cases), il));
        self.after_construct(g, follow, ctx)
    }

    /// Continues after an `if`/`switch` at its join.
    fn after_construct(&self, g: &Graph, follow: Option<usize>, ctx: &Ctx) -> Option<usize> {
        let f = follow?;
        if ctx.stop == Some(f) || self.is_placed(g, f) {
            return None;
        }
        Some(f)
    }

    fn place_try(
        &mut self,
        g: &Rc<Graph>,
        n: usize,
        gid: usize,
        ctx: &Ctx,
        out: &mut Vec<Stmt>,
    ) -> Option<usize> {
        // The statement after the try: prefer a node that isn't a plain return.
        let follow = g.succs[n].iter().copied().min_by_key(|t| {
            let b = match *t {
                Tgt::Node(x) => g.entry_block[x],
                Tgt::Exit(b) => b,
            };
            (self.trivial_exit(b).is_some(), self.offset(b))
        });
        let follow_block = follow.map(|t| match t {
            Tgt::Node(x) => g.entry_block[x],
            Tgt::Exit(b) => b,
        });
        // Leaving to `return x;` reads better as returning from inside the try.
        let returns = follow_block.is_some_and(|b| {
            matches!(
                self.trivial_exit(b).map(|s| s.kind),
                Some(StmtKind::Return(Some(_)))
            )
        });
        let inner = Ctx {
            stop: None,
            loop_header: None,
            loop_body: None,
            continue_block: ctx.continue_block,
            break_block: ctx.break_block,
        };
        // Leaving to the statement after the `try` is a jump inside it;
        // at the end of the body or a handler it's just falling out.
        let exit_jump = follow_block
            .filter(|_| !returns)
            .map(|b| match self.trivial_exit(b) {
                Some(stmt) => stmt.kind,
                None => StmtKind::Goto(self.offset(b)),
            });
        let strip = |stmts: &mut Vec<Stmt>| {
            if let Some(jump) = &exit_jump {
                strip_tail_jumps(stmts, jump);
            }
        };
        let mut body = self.region(Region::Try(gid), &inner);
        strip(&mut body);
        let mut catches = Vec::new();
        let mut finally = None;
        let mut fault = None;
        let clauses: Vec<(HandlerKind, bool)> = self.regions.groups[gid]
            .clauses
            .iter()
            .map(|c| (c.kind.clone(), c.filter.is_some()))
            .collect();
        for (c, (kind, has_filter)) in clauses.into_iter().enumerate() {
            let mut handler = self.region(Region::Handler(gid, c), &inner);
            strip(&mut handler);
            match kind {
                HandlerKind::Finally => finally = Some(handler),
                HandlerKind::Fault => fault = Some(handler),
                HandlerKind::Catch(_) | HandlerKind::Filter(_) => {
                    let ty = match &kind {
                        HandlerKind::Catch(t) => Some(MemberToken::from(t.clone())),
                        _ => None,
                    };
                    let var = take_exception_var(&mut handler);
                    let (filter, filter_body) = if has_filter {
                        let mut stmts = self.region(Region::Filter(gid, c), &inner);
                        let filter_var = take_exception_var(&mut stmts);
                        let stmts: Vec<Stmt> = stmts
                            .into_iter()
                            .filter(|s| !matches!(s.kind, StmtKind::Label(_)))
                            .collect();
                        match (stmts.as_slice(), &filter_var) {
                            (
                                [Stmt {
                                    kind: StmtKind::Return(Some(e)),
                                    ..
                                }],
                                None,
                            ) => (Some(e.clone()), Vec::new()),
                            _ => {
                                let mut body = Vec::new();
                                if let Some(v) = filter_var {
                                    body.push(Stmt::bare(StmtKind::Expr(Expr::assign(
                                        v,
                                        Expr::Exception,
                                    ))));
                                }
                                body.extend(stmts);
                                (None, body)
                            }
                        }
                    } else {
                        (None, Vec::new())
                    };
                    catches.push(Catch {
                        ty,
                        var,
                        filter,
                        filter_body,
                        body: handler,
                    });
                }
            }
        }
        out.push(Stmt::bare(StmtKind::Try {
            body,
            catches,
            finally,
            fault,
        }));
        if returns {
            return None;
        }
        let t = follow?;
        self.advance(g, n, t, ctx, out)
    }

    /// Structures region `r`.
    pub(super) fn region(&mut self, r: Region, outer: &Ctx) -> Vec<Stmt> {
        let g = self.graph(r);
        let mut out = Vec::new();
        if g.nodes.is_empty() {
            return out;
        }
        let ctx = Ctx {
            stop: None,
            loop_header: None,
            loop_body: None,
            ..outer.clone()
        };
        self.chain(&g, g.entry, &ctx, &mut out);
        // Place labelled nodes nothing placed, after the rest.
        loop {
            let pending = (0..g.nodes.len()).find(|&n| {
                let b = g.entry_block[n];
                g.reachable(n) && !self.is_placed(&g, n) && self.labels.contains(&b)
            });
            let Some(n) = pending else { break };
            self.chain(&g, n, &ctx, &mut out);
        }
        out
    }
}

/// The statement for a block ending that leaves the region or method.
fn place_exit(term: Term, il: Option<std::ops::Range<u32>>, out: &mut Vec<Stmt>) {
    let kind = match term {
        Term::Return(e) => StmtKind::Return(e),
        Term::Throw(e) => StmtKind::Throw(e),
        Term::EndFilter(e) => StmtKind::Return(Some(e)),
        Term::End => StmtKind::Comment("falls off the end".into()),
        Term::EndFinally | Term::Goto(_) | Term::Leave(_) | Term::Cond(..) | Term::Switch(..) => {
            return
        }
    };
    out.push(Stmt::new(kind, il));
}

/// Drops `jump` where it ends `stmts`: control reaching the end goes to the
/// same place.
fn strip_tail_jumps(stmts: &mut Vec<Stmt>, jump: &StmtKind) {
    while stmts.last().is_some_and(|s| s.kind == *jump) {
        stmts.pop();
    }
    let Some(last) = stmts.last_mut() else {
        return;
    };
    match &mut last.kind {
        StmtKind::If(_, then, els) => {
            strip_tail_jumps(then, jump);
            strip_tail_jumps(els, jump);
        }
        StmtKind::Try { body, catches, .. } => {
            strip_tail_jumps(body, jump);
            for c in catches {
                strip_tail_jumps(&mut c.body, jump);
            }
        }
        StmtKind::Expr(_)
        | StmtKind::Decl(..)
        | StmtKind::Return(_)
        | StmtKind::Throw(_)
        | StmtKind::Goto(_)
        | StmtKind::Label(_)
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::While(..)
        | StmtKind::DoWhile(..)
        | StmtKind::For { .. }
        | StmtKind::Foreach { .. }
        | StmtKind::Switch(..)
        | StmtKind::Using(..)
        | StmtKind::Comment(_) => {}
    }
}

/// Removes the `catch` handler's opening `ex = <exception>` and returns `ex`.
fn take_exception_var(handler: &mut Vec<Stmt>) -> Option<Expr> {
    let i = handler
        .iter()
        .position(|s| !matches!(s.kind, StmtKind::Label(_)))?;
    if let StmtKind::Expr(Expr::Assign(target, value)) = &handler[i].kind {
        if **value == Expr::Exception && matches!(**target, Expr::Local(_)) {
            let var = (**target).clone();
            handler.remove(i);
            return Some(var);
        }
    }
    let mut uses = false;
    walk_exprs(handler, &mut |e| {
        uses |= e.any(&mut |x| *x == Expr::Exception)
    });
    uses.then_some(Expr::Exception)
}
