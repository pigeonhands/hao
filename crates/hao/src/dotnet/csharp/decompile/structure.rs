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

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use super::{
    ast::{ends_in_jump, walk_blocks_mut, BinOp, Case, Catch, Const, Expr, Stmt, StmtKind},
    blocks::Cfg,
    stack::{BlockCode, Term},
};
use crate::dotnet::il::{ExceptionHandler, HandlerKind, MemberToken};

/// Where an exception region sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Region {
    Root,
    Try(usize),
    Handler(usize, usize),
    Filter(usize, usize),
}

/// One `try` with its clauses (handlers sharing a protected range).
struct Group {
    try_range: (usize, usize),
    clauses: Vec<Clause>,
}

struct Clause {
    kind: HandlerKind,
    handler: (usize, usize),
    filter: Option<(usize, usize)>,
}

/// The exception regions of a body.
struct Regions {
    groups: Vec<Group>,
    /// The innermost region of each block.
    of_block: Vec<Region>,
    /// The region each group sits in.
    group_parent: Vec<Region>,
}

impl Regions {
    fn build(handlers: &[ExceptionHandler], cfg: &Cfg) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        for h in handlers {
            let try_range = (h.try_start.0, h.try_end.0);
            let filter = match h.kind {
                HandlerKind::Filter(f) => Some((f.0, h.handler_start.0)),
                _ => None,
            };
            let clause = Clause {
                kind: h.kind.clone(),
                handler: (h.handler_start.0, h.handler_end.0),
                filter,
            };
            match groups.iter_mut().find(|g| g.try_range == try_range) {
                Some(g) => g.clauses.push(clause),
                None => groups.push(Group {
                    try_range,
                    clauses: vec![clause],
                }),
            }
        }
        // Every range with its region; the innermost containing range wins.
        let mut ranges: Vec<((usize, usize), Region)> = Vec::new();
        for (g, group) in groups.iter().enumerate() {
            ranges.push((group.try_range, Region::Try(g)));
            for (c, clause) in group.clauses.iter().enumerate() {
                ranges.push((clause.handler, Region::Handler(g, c)));
                if let Some(f) = clause.filter {
                    ranges.push((f, Region::Filter(g, c)));
                }
            }
        }
        let innermost = |at: usize| -> Region {
            ranges
                .iter()
                .filter(|((s, e), _)| *s <= at && at < *e)
                .min_by_key(|((s, e), _)| e - s)
                .map_or(Region::Root, |(_, r)| *r)
        };
        let of_block = cfg.blocks.iter().map(|b| innermost(b.start)).collect();
        let group_parent = groups
            .iter()
            .enumerate()
            .map(|(g, group)| {
                // The smallest range of another group that holds this whole try.
                let (s, e) = group.try_range;
                ranges
                    .iter()
                    .filter(|((rs, re), r)| {
                        group_of(*r) != Some(g) && *rs <= s && e <= *re && (rs, re) != (&s, &e)
                    })
                    .min_by_key(|((rs, re), _)| re - rs)
                    .map_or(Region::Root, |(_, r)| *r)
            })
            .collect();
        Self {
            groups,
            of_block,
            group_parent,
        }
    }

    /// The node of block `b` in region `r`: the block itself, the nested group
    /// holding it, or `None` if it's outside `r`.
    fn node_in(&self, r: Region, b: usize) -> Option<NodeKind> {
        let mut region = self.of_block[b];
        if region == r {
            return Some(NodeKind::Block(b));
        }
        loop {
            let g = group_of(region)?;
            let parent = self.group_parent[g];
            if parent == r {
                return Some(NodeKind::Group(g));
            }
            region = parent;
        }
    }

    /// Whether block `b` is inside group `g` (its try or any handler).
    fn in_group(&self, b: usize, g: usize) -> bool {
        let mut region = self.of_block[b];
        while let Some(rg) = group_of(region) {
            if rg == g {
                return true;
            }
            region = self.group_parent[rg];
        }
        false
    }
}

fn group_of(r: Region) -> Option<usize> {
    match r {
        Region::Root => None,
        Region::Try(g) | Region::Handler(g, _) | Region::Filter(g, _) => Some(g),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum NodeKind {
    Block(usize),
    Group(usize),
}

/// Where an edge in a region graph goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Tgt {
    Node(usize),
    /// A block outside the region.
    Exit(usize),
}

/// One region's graph, with dominators and loops.
struct Graph {
    nodes: Vec<NodeKind>,
    /// The first block of each node.
    entry_block: Vec<usize>,
    succs: Vec<Vec<Tgt>>,
    preds: Vec<Vec<usize>>,
    entry: usize,
    rpo_index: Vec<usize>,
    idom: Vec<usize>,
    /// Loop headers and the nodes in each loop.
    loops: HashMap<usize, Rc<Vec<bool>>>,
}

const UNREACHED: usize = usize::MAX;

impl Graph {
    fn reachable(&self, n: usize) -> bool {
        self.rpo_index[n] != UNREACHED
    }

    fn dominates(&self, a: usize, mut b: usize) -> bool {
        if !self.reachable(b) {
            return false;
        }
        loop {
            if a == b {
                return true;
            }
            if b == self.entry {
                return false;
            }
            b = self.idom[b];
        }
    }

    /// Predecessors other than back edges.
    fn forward_preds(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
        self.preds[n]
            .iter()
            .copied()
            .filter(move |&p| self.reachable(p) && !self.dominates(n, p))
    }

    fn compute(&mut self) {
        let n = self.nodes.len();
        // Reverse postorder by an iterative DFS.
        let succ_nodes: Vec<Vec<usize>> = self
            .succs
            .iter()
            .map(|ts| {
                ts.iter()
                    .filter_map(|t| match t {
                        Tgt::Node(s) => Some(*s),
                        Tgt::Exit(_) => None,
                    })
                    .collect()
            })
            .collect();
        let mut post = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        let mut stack = vec![(self.entry, 0usize)];
        seen[self.entry] = true;
        while let Some((node, i)) = stack.last_mut() {
            let node = *node;
            match succ_nodes[node].get(*i) {
                Some(&s) => {
                    *i += 1;
                    if !seen[s] {
                        seen[s] = true;
                        stack.push((s, 0));
                    }
                }
                None => {
                    post.push(node);
                    stack.pop();
                }
            }
        }
        post.reverse();
        let rpo = post;
        self.rpo_index = vec![UNREACHED; n];
        for (i, &node) in rpo.iter().enumerate() {
            self.rpo_index[node] = i;
        }

        self.idom = vec![UNREACHED; n];
        self.idom[self.entry] = self.entry;
        let mut changed = true;
        while changed {
            changed = false;
            for &node in rpo.iter().skip(1) {
                let mut new = UNREACHED;
                for &p in &self.preds[node] {
                    if self.idom[p] == UNREACHED {
                        continue;
                    }
                    new = if new == UNREACHED {
                        p
                    } else {
                        self.intersect(p, new)
                    };
                }
                if new != UNREACHED && self.idom[node] != new {
                    self.idom[node] = new;
                    changed = true;
                }
            }
        }

        // Natural loops: an edge to a node that dominates its source.
        let mut loops: HashMap<usize, Vec<bool>> = HashMap::new();
        for &node in &rpo {
            for t in &self.succs[node] {
                let Tgt::Node(h) = *t else { continue };
                if !self.dominates(h, node) {
                    continue;
                }
                let body = loops.entry(h).or_insert_with(|| vec![false; n]);
                body[h] = true;
                let mut work = vec![node];
                while let Some(x) = work.pop() {
                    if body[x] {
                        continue;
                    }
                    body[x] = true;
                    work.extend(self.preds[x].iter().copied().filter(|&p| self.reachable(p)));
                }
            }
        }
        self.loops = loops.into_iter().map(|(h, b)| (h, Rc::new(b))).collect();
    }

    fn intersect(&self, mut a: usize, mut b: usize) -> usize {
        while a != b {
            while self.rpo_index[a] > self.rpo_index[b] {
                a = self.idom[a];
            }
            while self.rpo_index[b] > self.rpo_index[a] {
                b = self.idom[b];
            }
        }
        a
    }
}

/// What the walk is inside of.
#[derive(Clone, Default)]
struct Ctx {
    /// A node the walk must stop at: the join of an enclosing `if`/`switch`.
    stop: Option<usize>,
    /// Leaving the region to this block just ends it (the statement after the `try`).
    exit_follow: Option<usize>,
    /// The innermost loop of this region: header node and body.
    loop_header: Option<usize>,
    loop_body: Option<Rc<Vec<bool>>>,
    /// Jumping to this block is `continue`.
    continue_block: Option<usize>,
    /// Jumping to this block is `break`.
    break_block: Option<usize>,
}

struct Structurer<'a> {
    code: Vec<Option<BlockCode>>,
    regions: Regions,
    cfg: &'a Cfg,
    placed: Vec<bool>,
    placed_groups: Vec<bool>,
    /// First blocks of `try` bodies, labelled before the `try` instead.
    try_entries: HashSet<usize>,
    /// Blocks that a `goto` targets.
    labels: HashSet<usize>,
    graphs: HashMap<Region, Rc<Graph>>,
}

impl Structurer<'_> {
    fn is_placed(&self, g: &Graph, n: usize) -> bool {
        match g.nodes[n] {
            NodeKind::Block(b) => self.placed[b],
            NodeKind::Group(gid) => self.placed_groups[gid],
        }
    }

    fn offset(&self, b: usize) -> u32 {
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
                if ctx.exit_follow != Some(b) {
                    self.jump(b, ctx, out);
                }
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
            exit_follow: ctx.exit_follow,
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
                if ctx.exit_follow != Some(b) {
                    self.jump(b, ctx, out);
                }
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
        let code = self.code[b].clone()?;
        out.extend(code.stmts);
        let il = Some(code.term_il.clone());
        match code.term {
            Term::Goto(t) | Term::Leave(t) => {
                let t = self.tgt_of(g, n, t);
                self.advance(g, n, t, ctx, out)
            }
            Term::Return(e) => {
                out.push(Stmt::new(StmtKind::Return(e), il));
                None
            }
            Term::Throw(e) => {
                out.push(Stmt::new(StmtKind::Throw(e), il));
                None
            }
            Term::EndFinally => None,
            Term::EndFilter(e) => {
                out.push(Stmt::new(StmtKind::Return(Some(e)), il));
                None
            }
            Term::End => {
                out.push(Stmt::new(StmtKind::Comment("falls off the end".into()), il));
                None
            }
            Term::Cond(cond, yes, no) => {
                let follow = self.follow(g, n, ctx);
                let inner = Ctx {
                    stop: follow,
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
            Term::Switch(value, targets, default) => {
                let follow = self.follow(g, n, ctx);
                let follow_block = follow.map(|f| g.entry_block[f]);
                let inner = Ctx {
                    stop: follow,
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
        }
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
            exit_follow: if returns { None } else { follow_block },
            loop_header: None,
            loop_body: None,
            continue_block: ctx.continue_block,
            break_block: ctx.break_block,
        };
        let body = self.region(Region::Try(gid), &inner);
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
    fn region(&mut self, r: Region, outer: &Ctx) -> Vec<Stmt> {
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
    super::ast::walk_exprs(handler, &mut |e| {
        uses |= e.any(&mut |x| *x == Expr::Exception)
    });
    uses.then_some(Expr::Exception)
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
                    if u != t && same(t, u) {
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
                        if tx == ty && jx == jy && matches!(**tx, Expr::Temp(_)) {
                            let value = Expr::Ternary(Box::new(c1), vx.clone(), vy.clone());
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
) -> Vec<Stmt> {
    let regions = Regions::build(handlers, cfg);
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
    };
    let mut stmts = s.region(Region::Root, &Ctx::default());
    let gotos: HashSet<u32> = s.labels.iter().map(|&b| s.offset(b)).collect();
    cleanup(&mut stmts, &gotos);
    stmts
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
        if cond.has_side_effects() {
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
        il::{instruction_offsets, Instruction, Label, MethodBody, OpCode, Operand},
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
        structure(lifted.blocks, &cfg, &body.exception_handlers)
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
