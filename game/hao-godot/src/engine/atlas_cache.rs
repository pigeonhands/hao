//! Atlases read back from the GPU, kept because many textures share one.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use super::texture_readback::TextureRgba;

/// How many bytes of pixels are kept: four atlases of 4096 x 4096.
pub(super) const LIMIT: usize = 256 * 1024 * 1024;

static CACHE: Mutex<AtlasCache> = Mutex::new(AtlasCache::new(LIMIT));

/// The process's cache.
pub(super) fn cache() -> MutexGuard<'static, AtlasCache> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Atlases by RID, up to a number of bytes. Past that the ones used longest
/// ago are dropped.
pub(super) struct AtlasCache {
    /// The one used longest ago first.
    atlases: VecDeque<(u64, Arc<TextureRgba>)>,
    bytes: usize,
    limit: usize,
}

impl AtlasCache {
    const fn new(limit: usize) -> Self {
        Self {
            atlases: VecDeque::new(),
            bytes: 0,
            limit,
        }
    }

    pub(super) fn get(&mut self, rid: u64) -> Option<Arc<TextureRgba>> {
        let index = self.atlases.iter().position(|(kept, _)| *kept == rid)?;
        let entry = self.atlases.remove(index)?;
        let atlas = entry.1.clone();
        self.atlases.push_back(entry);
        Some(atlas)
    }

    /// Keeps `atlas`, unless it alone is over the limit.
    pub(super) fn insert(&mut self, rid: u64, atlas: Arc<TextureRgba>) {
        self.remove(rid);
        let added = atlas.pixels.len();
        if added > self.limit {
            return;
        }
        while self.bytes + added > self.limit {
            let Some((_, dropped)) = self.atlases.pop_front() else {
                break;
            };
            self.bytes -= dropped.pixels.len();
        }
        self.bytes += added;
        self.atlases.push_back((rid, atlas));
    }

    fn remove(&mut self, rid: u64) {
        if let Some(index) = self.atlases.iter().position(|(kept, _)| *kept == rid) {
            if let Some((_, removed)) = self.atlases.remove(index) {
                self.bytes -= removed.pixels.len();
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.atlases = VecDeque::new();
        self.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atlas(bytes: usize) -> Arc<TextureRgba> {
        Arc::new(TextureRgba {
            width: bytes as u32 / 4,
            height: 1,
            pixels: vec![0; bytes],
        })
    }

    #[test]
    fn the_atlas_used_longest_ago_is_dropped_first() {
        let mut cache = AtlasCache::new(100);
        cache.insert(1, atlas(40));
        cache.insert(2, atlas(40));
        assert!(cache.get(1).is_some());
        cache.insert(3, atlas(40));
        assert!(cache.get(2).is_none());
        assert!(cache.get(1).is_some() && cache.get(3).is_some());
        assert_eq!(cache.bytes, 80);
        // One that needs all the room.
        cache.insert(4, atlas(100));
        assert!(cache.get(1).is_none() && cache.get(3).is_none());
        assert!(cache.get(4).is_some());
        assert_eq!(cache.bytes, 100);
    }

    #[test]
    fn an_atlas_over_the_limit_is_not_kept_and_drops_nothing() {
        let mut cache = AtlasCache::new(100);
        cache.insert(1, atlas(60));
        cache.insert(2, atlas(104));
        assert!(cache.get(2).is_none());
        assert!(cache.get(1).is_some());
    }

    #[test]
    fn an_atlas_kept_twice_counts_once() {
        let mut cache = AtlasCache::new(100);
        cache.insert(1, atlas(40));
        cache.insert(1, atlas(60));
        assert_eq!((cache.bytes, cache.atlases.len()), (60, 1));
        assert_eq!(cache.get(1).unwrap().pixels.len(), 60);
        cache.clear();
        assert_eq!(cache.bytes, 0);
        assert!(cache.get(1).is_none());
    }
}
