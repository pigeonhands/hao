//! Editing a block graph's exception regions.

use super::{BlockGraph, BlockRange, CfgError, ExceptionRegion, RegionHandler};

impl BlockGraph {
    /// Removes the exception region at `region_index` of
    /// [`exception_regions`](Self::exception_regions) and returns it. Its
    /// blocks stay in the graph as ordinary code: a handler that nothing
    /// branches to is then unreachable, and
    /// [`remove_unreachable`](Self::remove_unreachable) drops it.
    ///
    /// ```
    /// use hao::dotnet::il::{cfg::BlockGraph, Emitter, OpCode};
    ///
    /// // try { nop } finally { nop } ret
    /// let body = Emitter::build(|e| {
    ///     e.try_finally(|e| { e.op(OpCode::Nop); }, |e| { e.op(OpCode::Nop); });
    ///     e.ret();
    /// });
    /// let mut graph = BlockGraph::from_body(&body).unwrap();
    /// let region = graph.remove_region(0);
    /// assert!(graph.exception_regions().is_empty());
    /// assert_eq!(graph.len(), 3);
    ///
    /// // Putting it back restores the body.
    /// assert_eq!(graph.push_region(region), Ok(0));
    /// assert_eq!(graph.try_to_body().unwrap(), body);
    /// ```
    ///
    /// # Panics
    ///
    /// If `region_index` isn't a region of this graph.
    pub fn remove_region(&mut self, region_index: usize) -> ExceptionRegion {
        assert!(
            region_index < self.regions.len(),
            "region {region_index} is not in a graph of {} regions",
            self.regions.len()
        );
        self.regions.remove(region_index)
    }

    /// Adds `region` after the existing exception regions and returns its
    /// index in [`exception_regions`](Self::exception_regions). Writing a body
    /// orders nested regions innermost first whatever order they were added
    /// in.
    ///
    /// Fails with [`CfgError::RegionRangeInvalid`] when the `try` or handler
    /// range is empty or names a block the graph doesn't have, or when a
    /// filter doesn't start at a block before the handler.
    pub fn push_region(&mut self, region: ExceptionRegion) -> Result<usize, CfgError> {
        let block_count = self.blocks.len();
        let check = |range: BlockRange, part: &'static str| {
            if range.is_empty() || range.end.0 > block_count {
                return Err(CfgError::RegionRangeInvalid { part });
            }
            Ok(())
        };
        check(region.try_blocks, "try")?;
        check(region.handler_blocks, "handler")?;
        match region.handler {
            RegionHandler::Filter { .. } => {
                let filter = region.filter_blocks().expect("a filter has filter blocks");
                check(filter, "filter")?;
            }
            RegionHandler::Catch(_) | RegionHandler::Finally | RegionHandler::Fault => {}
        }
        self.regions.push(region);
        Ok(self.regions.len() - 1)
    }
}
