//! The UI sprite caches, bounded by a warm LRU budget: sprites currently shown (or held by a
//! material) stay resident, and recently closed UI textures stay warm up to the cache cap so
//! reopening panels does not re-read MPQs or re-decode BLPs on the main thread.

use std::collections::HashMap;
use std::hash::Hash;

use bevy::image::Image;
use bevy::prelude::*;

/// Idle UI sprites kept warm per cache after their panel closes (~8 MiB for 512 64×64 icons).
const DEFAULT_WARM_CAPACITY: usize = 512;

/// Sprites by key, each with a monotonic last-use tick. Misses are cached as `None` and never
/// released, so a bad path never re-walks the chain per frame.
pub(super) struct SpriteCache<K> {
    map: HashMap<K, (Option<Handle<Image>>, u64)>,
    tick: u64,
    last_sweep_tick: u64,
    warm_capacity: usize,
}

impl<K> Default for SpriteCache<K> {
    fn default() -> Self {
        Self::with_warm_capacity(DEFAULT_WARM_CAPACITY)
    }
}

impl<K> SpriteCache<K> {
    pub(super) fn with_warm_capacity(warm_capacity: usize) -> Self {
        Self {
            map: HashMap::new(),
            tick: 0,
            last_sweep_tick: 0,
            warm_capacity,
        }
    }
}

impl<K: Eq + Hash + Clone> SpriteCache<K> {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    /// A lookup, which counts as a use: `None` when the key was never asked for.
    pub(super) fn get(&mut self, key: &K) -> Option<Option<Handle<Image>>> {
        let now = self.next_tick();
        let (handle, last_used) = self.map.get_mut(key)?;
        *last_used = now;
        Some(handle.clone())
    }

    pub(super) fn insert(&mut self, key: K, handle: Option<Handle<Image>>) {
        let now = self.next_tick();
        self.map.insert(key, (handle, now));
    }

    /// Drop the cached misses, so a path asked before it existed gets a second look.
    pub(super) fn forget_misses(&mut self) {
        self.map.retain(|_, (handle, _)| handle.is_some());
    }

    /// Drop idle, unheld sprites beyond `warm_capacity`, oldest first: active UI quads and
    /// externally held handles stay resident, and recently closed panels stay warm for re-open.
    pub(super) fn release_unused(&mut self) -> usize {
        let sweep_cutoff = self.last_sweep_tick;
        self.last_sweep_tick = self.tick;

        let mut idle: Vec<(u64, K)> = self
            .map
            .iter()
            .filter_map(|(k, (handle, last_used))| {
                let h = handle.as_ref()?;
                if *last_used > sweep_cutoff || !only_held_here(h) {
                    return None;
                }
                Some((*last_used, k.clone()))
            })
            .collect();

        if idle.len() <= self.warm_capacity {
            return 0;
        }
        let drop_count = idle.len() - self.warm_capacity;
        idle.select_nth_unstable_by_key(drop_count - 1, |(t, _)| *t);
        for (_, key) in idle.into_iter().take(drop_count) {
            self.map.remove(&key);
        }
        drop_count
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.map.len()
    }
}

/// Whether this cache's handle is the asset's last strong one.
fn only_held_here(handle: &Handle<Image>) -> bool {
    matches!(handle, Handle::Strong(arc) if std::sync::Arc::strong_count(arc) == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(images: &mut Assets<Image>) -> Handle<Image> {
        images.add(Image::default())
    }

    #[test]
    fn a_sprite_unasked_for_a_whole_sweep_and_held_nowhere_else_is_released() {
        let mut images = Assets::<Image>::default();
        let mut cache = SpriteCache::with_warm_capacity(0);
        cache.insert("a", Some(image(&mut images)));
        // Inserted counts as used: the first sweep keeps it, the next one with no lookup drops it.
        assert_eq!(cache.release_unused(), 0);
        assert_eq!(cache.release_unused(), 1);
        assert_eq!(cache.get(&"a"), None);
    }

    #[test]
    fn a_lookup_between_sweeps_keeps_a_sprite() {
        let mut images = Assets::<Image>::default();
        let mut cache = SpriteCache::with_warm_capacity(0);
        cache.insert("a", Some(image(&mut images)));
        for _ in 0..3 {
            assert!(cache.get(&"a").is_some_and(|h| h.is_some()));
            assert_eq!(cache.release_unused(), 0);
        }
    }

    #[test]
    fn a_sprite_something_else_holds_stays_until_it_lets_go() {
        let mut images = Assets::<Image>::default();
        let mut cache = SpriteCache::with_warm_capacity(0);
        let held = image(&mut images);
        cache.insert("a", Some(held.clone()));
        cache.release_unused();
        assert_eq!(cache.release_unused(), 0, "a material still samples it");
        drop(held);
        assert_eq!(cache.release_unused(), 1);
    }

    #[test]
    fn a_cached_miss_is_never_released() {
        let mut cache = SpriteCache::<&str>::with_warm_capacity(0);
        cache.insert("bad", None);
        cache.release_unused();
        assert_eq!(cache.release_unused(), 0);
        assert_eq!(cache.get(&"bad"), Some(None));
        cache.forget_misses();
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn idle_sprites_stay_warm_up_to_lru_capacity_and_evict_oldest() {
        let mut images = Assets::<Image>::default();
        let mut cache = SpriteCache::with_warm_capacity(2);
        cache.insert("a", Some(image(&mut images)));
        cache.insert("b", Some(image(&mut images)));
        cache.insert("c", Some(image(&mut images)));
        // First sweep sees all three used since last sweep.
        assert_eq!(cache.release_unused(), 0);
        // Touch "a" so "b" becomes the oldest idle entry.
        assert!(cache.get(&"a").is_some());
        assert_eq!(cache.release_unused(), 0);
        // Next sweep: all three are now idle; only the oldest ("b") is evicted to fit capacity 2.
        assert_eq!(cache.release_unused(), 1);
        assert_eq!(cache.get(&"b"), None);
        assert!(cache.get(&"a").is_some());
        assert!(cache.get(&"c").is_some());
    }
}
