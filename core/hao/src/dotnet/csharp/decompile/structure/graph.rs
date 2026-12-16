//! One exception region's node graph, with dominators and natural loops.

use std::{collections::HashMap, rc::Rc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum NodeKind {
    Block(usize),
    Group(usize),
}

/// Where an edge in a region graph goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Tgt {
    Node(usize),
    /// A block outside the region.
    Exit(usize),
}

/// One region's graph, with dominators and loops.
pub(super) struct Graph {
    pub(super) nodes: Vec<NodeKind>,
    /// The first block of each node.
    pub(super) entry_block: Vec<usize>,
    pub(super) succs: Vec<Vec<Tgt>>,
    pub(super) preds: Vec<Vec<usize>>,
    pub(super) entry: usize,
    pub(super) rpo_index: Vec<usize>,
    pub(super) idom: Vec<usize>,
    /// Loop headers and the nodes in each loop.
    pub(super) loops: HashMap<usize, Rc<Vec<bool>>>,
}

const UNREACHED: usize = usize::MAX;

impl Graph {
    pub(super) fn reachable(&self, n: usize) -> bool {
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
    pub(super) fn forward_preds(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
        self.preds[n]
            .iter()
            .copied()
            .filter(move |&p| self.reachable(p) && !self.dominates(n, p))
    }

    pub(super) fn compute(&mut self) {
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
