//! Editing a block graph: edges, unreachable blocks and layout.

use super::{Block, BlockGraph, BlockId, BlockRange, CfgError, RegionHandler};

impl BlockGraph {
    /// Appends `block` after the last block and returns its id. It starts with
    /// no edges; give it some with [`set_targets`](Self::set_targets) and
    /// [`set_fall_through`](Self::set_fall_through). It lies outside every
    /// exception region: a region that ran to the end of the method still ends
    /// before it.
    pub fn push_block(&mut self, mut block: Block) -> BlockId {
        let id = BlockId(self.blocks.len());
        block.fall_through = None;
        block.targets.clear();
        self.blocks.push(block);
        self.predecessors.push(Vec::new());
        id
    }

    /// Replaces `block`'s branch targets (see [`Block::targets`]).
    ///
    /// # Panics
    ///
    /// If `block` or a target isn't a block of this graph.
    pub fn set_targets(&mut self, block: BlockId, targets: Vec<BlockId>) {
        self.assert_block(block);
        targets.iter().for_each(|&t| self.assert_block(t));
        self.unlink_successors(block);
        self.blocks[block.0].targets = targets;
        self.link_successors(block);
    }

    /// Replaces `block`'s fall-through edge (see [`Block::fall_through`]).
    ///
    /// # Panics
    ///
    /// If `block` or `fall_through` isn't a block of this graph.
    pub fn set_fall_through(&mut self, block: BlockId, fall_through: Option<BlockId>) {
        self.assert_block(block);
        fall_through.iter().for_each(|&t| self.assert_block(t));
        self.unlink_successors(block);
        self.blocks[block.0].fall_through = fall_through;
        self.link_successors(block);
    }

    /// Points every edge from `block` to `old_target` at `new_target` instead.
    /// Returns whether an edge changed, which is never the case when
    /// `old_target == new_target`.
    ///
    /// # Panics
    ///
    /// If `block` or `new_target` isn't a block of this graph.
    pub fn redirect_edge(
        &mut self,
        block: BlockId,
        old_target: BlockId,
        new_target: BlockId,
    ) -> bool {
        self.assert_block(block);
        self.assert_block(new_target);
        if old_target == new_target || !self.successors(block).any(|s| s == old_target) {
            return false;
        }
        self.unlink_successors(block);
        let edited = &mut self.blocks[block.0];
        if edited.fall_through == Some(old_target) {
            edited.fall_through = Some(new_target);
        }
        for target in &mut edited.targets {
            if *target == old_target {
                *target = new_target;
            }
        }
        self.link_successors(block);
        true
    }

    /// Removes the blocks that can't be reached from the entry, renumbering
    /// the rest in order and remapping every edge and exception region.
    /// Handlers are entered by the runtime, so each region's first `try`,
    /// handler and filter block counts as reachable. A region whose end block
    /// is removed now ends where the next surviving block starts. Returns
    /// whether anything was removed.
    pub fn remove_unreachable(&mut self) -> bool {
        let block_count = self.blocks.len();
        let mut reachable = vec![false; block_count];
        let mut pending = vec![self.entry()];
        for region in &self.regions {
            pending.push(region.try_blocks.start);
            pending.push(region.handler_blocks.start);
            if let RegionHandler::Filter { filter_start } = region.handler {
                pending.push(filter_start);
            }
        }
        while let Some(block) = pending.pop() {
            if block.0 >= block_count || reachable[block.0] {
                continue;
            }
            reachable[block.0] = true;
            pending.extend(self.successors(block).filter(|s| !reachable[s.0]));
        }
        if reachable.iter().all(|&kept| kept) {
            return false;
        }

        // Old id -> new id for survivors; anything else, including the end
        // sentinel, maps to the new block count.
        let mut new_id = vec![None; block_count];
        let mut survivors = 0;
        for (old, &kept) in reachable.iter().enumerate() {
            if kept {
                new_id[old] = Some(BlockId(survivors));
                survivors += 1;
            }
        }
        let end = BlockId(survivors);
        let remap = |block: BlockId| new_id.get(block.0).copied().flatten().unwrap_or(end);
        // A half-open end whose block is gone moves to the next survivor.
        let remap_end = |block: BlockId| {
            (block.0..block_count)
                .find_map(|old| new_id[old])
                .unwrap_or(end)
        };

        let old_blocks = std::mem::take(&mut self.blocks);
        self.blocks = old_blocks
            .into_iter()
            .zip(&reachable)
            .filter(|(_, &kept)| kept)
            .map(|(mut block, _)| {
                block.fall_through = block.fall_through.map(remap);
                block.targets.iter_mut().for_each(|t| *t = remap(*t));
                block
            })
            .collect();
        for region in &mut self.regions {
            region.try_blocks = BlockRange {
                start: remap(region.try_blocks.start),
                end: remap_end(region.try_blocks.end),
            };
            region.handler_blocks = BlockRange {
                start: remap(region.handler_blocks.start),
                end: remap_end(region.handler_blocks.end),
            };
            if let RegionHandler::Filter { filter_start } = &mut region.handler {
                *filter_start = remap(*filter_start);
            }
        }
        self.recompute_predecessors();
        true
    }

    /// Lays the blocks out in `layout` order: the block at `layout[i]` gets id
    /// `i`, and every edge and exception region is remapped. The entry block
    /// must stay first, and each region's `try`, handler and filter blocks must
    /// stay contiguous. [`to_body`](Self::to_body) then adds a `br` wherever a
    /// fall-through edge no longer leads to the next block.
    pub fn reorder(&mut self, layout: &[BlockId]) -> Result<(), CfgError> {
        let block_count = self.blocks.len();
        let mut new_id = vec![None; block_count];
        for (position, &old) in layout.iter().enumerate() {
            match new_id.get_mut(old.0) {
                Some(slot @ None) => *slot = Some(BlockId(position)),
                Some(Some(_)) | None => return Err(CfgError::LayoutNotPermutation { block_count }),
            }
        }
        if layout.len() != block_count {
            return Err(CfgError::LayoutNotPermutation { block_count });
        }
        if layout.first() != Some(&self.entry()) {
            return Err(CfgError::LayoutMovesEntry);
        }
        let remap = |block: BlockId| new_id.get(block.0).copied().flatten().unwrap_or(block);
        let remap_range = |range: BlockRange| -> Option<BlockRange> {
            let start = range.iter().map(|b| remap(b).0).min()?;
            let contiguous = range.iter().all(|b| remap(b).0 < start + range.len());
            contiguous.then_some(BlockRange {
                start: BlockId(start),
                end: BlockId(start + range.len()),
            })
        };

        let mut regions = self.regions.clone();
        for (index, region) in regions.iter_mut().enumerate() {
            let split = CfgError::LayoutSplitsRegion { region: index };
            let filter = region.filter_blocks();
            region.try_blocks = remap_range(region.try_blocks).ok_or_else(|| split.clone())?;
            region.handler_blocks =
                remap_range(region.handler_blocks).ok_or_else(|| split.clone())?;
            if let (Some(filter), RegionHandler::Filter { filter_start }) =
                (filter, &mut region.handler)
            {
                let moved = remap_range(filter).ok_or_else(|| split.clone())?;
                if moved.end != region.handler_blocks.start {
                    return Err(split);
                }
                *filter_start = moved.start;
            }
        }

        let mut old_blocks: Vec<Option<Block>> = std::mem::take(&mut self.blocks)
            .into_iter()
            .map(Some)
            .collect();
        self.blocks = layout
            .iter()
            .map(|old| {
                let mut block = old_blocks[old.0].take().expect("layout is a permutation");
                block.fall_through = block.fall_through.map(remap);
                block.targets.iter_mut().for_each(|t| *t = remap(*t));
                block
            })
            .collect();
        self.regions = regions;
        self.recompute_predecessors();
        Ok(())
    }

    /// Rebuilds every predecessor list from the blocks' edges, each sorted by
    /// block id.
    pub(super) fn recompute_predecessors(&mut self) {
        self.predecessors = vec![Vec::new(); self.blocks.len()];
        for id in 0..self.blocks.len() {
            self.link_successors(BlockId(id));
        }
    }

    fn assert_block(&self, block: BlockId) {
        assert!(
            block.0 < self.blocks.len(),
            "block {} is not in a graph of {} blocks",
            block.0,
            self.blocks.len()
        );
    }

    fn unlink_successors(&mut self, block: BlockId) {
        let successors: Vec<BlockId> = self.successors(block).collect();
        for successor in successors {
            let list = &mut self.predecessors[successor.0];
            if let Ok(at) = list.binary_search(&block) {
                list.remove(at);
            }
        }
    }

    fn link_successors(&mut self, block: BlockId) {
        let successors: Vec<BlockId> = self.successors(block).collect();
        for successor in successors {
            let list = &mut self.predecessors[successor.0];
            if let Err(at) = list.binary_search(&block) {
                list.insert(at, block);
            }
        }
    }
}
