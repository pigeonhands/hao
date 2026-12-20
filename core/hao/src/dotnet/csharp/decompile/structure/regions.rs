//! The exception regions of a body and the `(block → region/node)` queries the
//! structurer runs against them.

use super::super::blocks::Cfg;
use super::graph::NodeKind;
use crate::dotnet::il::{ExceptionHandler, HandlerKind};

/// Where an exception region sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Region {
    Root,
    Try(usize),
    Handler(usize, usize),
    Filter(usize, usize),
}

/// One `try` with its clauses (handlers sharing a protected range).
pub(super) struct Group {
    pub(super) try_range: (usize, usize),
    pub(super) clauses: Vec<Clause>,
}

pub(super) struct Clause {
    pub(super) kind: HandlerKind,
    pub(super) handler: (usize, usize),
    pub(super) filter: Option<(usize, usize)>,
}

/// The exception regions of a body.
pub(super) struct Regions {
    pub(super) groups: Vec<Group>,
    /// The innermost region of each block.
    pub(super) of_block: Vec<Region>,
    /// The region each group sits in.
    pub(super) group_parent: Vec<Region>,
}

impl Regions {
    /// Groups `handlers` by protected range; an error when two regions
    /// overlap without one holding the other.
    pub(super) fn build(handlers: &[ExceptionHandler], cfg: &Cfg) -> Result<Self, String> {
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
        for (i, &((s1, e1), r1)) in ranges.iter().enumerate() {
            for &((s2, e2), r2) in &ranges[i + 1..] {
                let disjoint = e1 <= s2 || e2 <= s1;
                let nested = (s1 <= s2 && e2 <= e1) || (s2 <= s1 && e1 <= e2);
                if !disjoint && (!nested || (s1, e1) == (s2, e2)) {
                    return Err(format!(
                        "exception regions {r1:?} ({s1}..{e1}) and {r2:?} ({s2}..{e2}) overlap without nesting"
                    ));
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
        Ok(Self {
            groups,
            of_block,
            group_parent,
        })
    }

    /// The node of block `b` in region `r`: the block itself, the nested group
    /// holding it, or `None` if it's outside `r`.
    pub(super) fn node_in(&self, r: Region, b: usize) -> Option<NodeKind> {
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
    pub(super) fn in_group(&self, b: usize, g: usize) -> bool {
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
