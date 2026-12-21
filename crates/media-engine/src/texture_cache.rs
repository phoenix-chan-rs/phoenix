//! VRAM-budgeted LRU texture cache.
//!
//! [`TextureBudgetCache`] is GUI-framework-agnostic: it is generic over the texture handle type `T`
//! so `crates/phoenix-gui` can store its GPU texture handles (GPUI `RenderImage`, etc.) while
//! headless code and tests can store decoded RGBA frames (`Arc<DecodedMedia>`).
//!
//! Every entry is charged exactly `width * height * 4` bytes per frame (RGBA8), and the total is
//! **never** allowed to exceed the configured byte cap: inserts evict least-recently-used entries
//! until the new texture fits, and textures larger than the whole budget are rejected outright.
//! Evicted handles are handed back to the caller so the GPU layer can release them deterministically.

use std::sync::Arc;

use lru::LruCache;

use crate::decoder::DecodedMedia;
use crate::loader::MediaKey;

/// Default VRAM budget for decoded textures: 384 MiB.
pub const DEFAULT_TEXTURE_BUDGET_BYTES: usize = 384 * 1024 * 1024;

/// Exact RGBA8 footprint of a `width x height` texture with `frames` layers.
pub fn rgba_texture_bytes(width: u32, height: u32, frames: usize) -> usize {
    (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4)
        .saturating_mul(frames.max(1))
}

/// A texture removed from the cache (LRU eviction, replacement, explicit removal, or budget shrink).
#[derive(Debug)]
pub struct EvictedTexture<T> {
    pub key: MediaKey,
    pub value: T,
    pub bytes: usize,
}

/// Returned when a texture alone exceeds the whole byte budget; the caller keeps ownership.
#[derive(Debug)]
pub struct OversizedTexture<T> {
    pub key: MediaKey,
    pub value: T,
    pub bytes: usize,
    pub capacity_bytes: usize,
}

struct Entry<T> {
    value: T,
    bytes: usize,
}

/// LRU cache keyed by [`MediaKey`] that strictly bounds total texture bytes.
pub struct TextureBudgetCache<T> {
    entries: LruCache<MediaKey, Entry<T>>,
    used_bytes: usize,
    capacity_bytes: usize,
}

impl<T> Default for TextureBudgetCache<T> {
    fn default() -> Self {
        Self::new(DEFAULT_TEXTURE_BUDGET_BYTES)
    }
}

impl<T> TextureBudgetCache<T> {
    /// Creates a cache with a `capacity_bytes` VRAM budget.
    pub fn new(capacity_bytes: usize) -> Self {
        Self {
            entries: LruCache::unbounded(),
            used_bytes: 0,
            capacity_bytes,
        }
    }

    pub fn capacity_bytes(&self) -> usize {
        self.capacity_bytes
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, key: &MediaKey) -> bool {
        self.entries.contains(key)
    }

    /// Bytes charged for `key`, if cached (does not touch LRU order).
    pub fn bytes_of(&self, key: &MediaKey) -> Option<usize> {
        self.entries.peek(key).map(|e| e.bytes)
    }

    /// Inserts a single-frame `width x height` RGBA texture.
    pub fn insert(
        &mut self,
        key: MediaKey,
        width: u32,
        height: u32,
        value: T,
    ) -> Result<Vec<EvictedTexture<T>>, OversizedTexture<T>> {
        self.insert_with_bytes(key, rgba_texture_bytes(width, height, 1), value)
    }

    /// Inserts a multi-frame texture (e.g. an animation's frame array) of `frames` layers.
    pub fn insert_frames(
        &mut self,
        key: MediaKey,
        width: u32,
        height: u32,
        frames: usize,
        value: T,
    ) -> Result<Vec<EvictedTexture<T>>, OversizedTexture<T>> {
        self.insert_with_bytes(key, rgba_texture_bytes(width, height, frames), value)
    }

    /// Inserts `value` charged `bytes`, evicting LRU entries until it fits.
    ///
    /// Any previous value for `key` is returned in the eviction list. On `Err`, the cache is
    /// left unchanged except that a previous entry for `key` (now stale) is still present.
    pub fn insert_with_bytes(
        &mut self,
        key: MediaKey,
        bytes: usize,
        value: T,
    ) -> Result<Vec<EvictedTexture<T>>, OversizedTexture<T>> {
        if bytes > self.capacity_bytes {
            return Err(OversizedTexture {
                key,
                value,
                bytes,
                capacity_bytes: self.capacity_bytes,
            });
        }

        let mut evicted = Vec::new();
        if let Some(old) = self.remove(&key) {
            evicted.push(old);
        }
        while self.used_bytes + bytes > self.capacity_bytes {
            match self.pop_lru() {
                Some(e) => evicted.push(e),
                None => break,
            }
        }
        debug_assert!(self.used_bytes + bytes <= self.capacity_bytes);
        self.used_bytes += bytes;
        self.entries.put(key, Entry { value, bytes });
        Ok(evicted)
    }

    /// Returns the texture for `key` and marks it most-recently-used.
    pub fn get(&mut self, key: &MediaKey) -> Option<&T> {
        self.entries.get(key).map(|e| &e.value)
    }

    /// Returns the texture for `key` without changing LRU order.
    pub fn peek(&self, key: &MediaKey) -> Option<&T> {
        self.entries.peek(key).map(|e| &e.value)
    }

    /// Marks `key` most-recently-used (e.g. it was drawn this frame). Returns whether it exists.
    pub fn touch(&mut self, key: &MediaKey) -> bool {
        self.entries.promote(key);
        self.entries.contains(key)
    }

    pub fn remove(&mut self, key: &MediaKey) -> Option<EvictedTexture<T>> {
        let (key, entry) = self.entries.pop_entry(key)?;
        self.used_bytes -= entry.bytes;
        Some(EvictedTexture {
            key,
            value: entry.value,
            bytes: entry.bytes,
        })
    }

    /// Evicts and returns the least-recently-used texture.
    pub fn pop_lru(&mut self) -> Option<EvictedTexture<T>> {
        let (key, entry) = self.entries.pop_lru()?;
        self.used_bytes -= entry.bytes;
        Some(EvictedTexture {
            key,
            value: entry.value,
            bytes: entry.bytes,
        })
    }

    /// Changes the budget, evicting LRU entries until usage fits the new cap.
    pub fn set_capacity_bytes(&mut self, capacity_bytes: usize) -> Vec<EvictedTexture<T>> {
        self.capacity_bytes = capacity_bytes;
        let mut evicted = Vec::new();
        while self.used_bytes > self.capacity_bytes {
            match self.pop_lru() {
                Some(e) => evicted.push(e),
                None => break,
            }
        }
        evicted
    }

    /// Removes every texture, returning them for release.
    pub fn clear(&mut self) -> Vec<EvictedTexture<T>> {
        let mut out = Vec::with_capacity(self.entries.len());
        while let Some(e) = self.pop_lru() {
            out.push(e);
        }
        out
    }

    /// Keys from most- to least-recently-used.
    pub fn keys_mru(&self) -> impl Iterator<Item = &MediaKey> {
        self.entries.iter().map(|(k, _)| k)
    }
}

impl TextureBudgetCache<Arc<DecodedMedia>> {
    /// Inserts CPU-side decoded media, charged its exact RGBA byte size across all frames.
    pub fn insert_decoded(
        &mut self,
        key: MediaKey,
        media: Arc<DecodedMedia>,
    ) -> Result<Vec<EvictedTexture<Arc<DecodedMedia>>>, OversizedTexture<Arc<DecodedMedia>>> {
        let bytes = media.byte_len();
        self.insert_with_bytes(key, bytes, media)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoder::DecodedFrame;

    fn key(n: u64) -> MediaKey {
        MediaKey::thumb("g", n, None)
    }

    #[test]
    fn default_budget_is_384_mib() {
        let cache: TextureBudgetCache<()> = TextureBudgetCache::default();
        assert_eq!(cache.capacity_bytes(), 384 * 1024 * 1024);
    }

    #[test]
    fn charges_exact_rgba_bytes() {
        let mut cache = TextureBudgetCache::new(1_000_000);
        cache.insert(key(1), 100, 50, "a").unwrap();
        assert_eq!(cache.bytes_of(&key(1)), Some(100 * 50 * 4));
        cache.insert_frames(key(2), 10, 10, 3, "b").unwrap();
        assert_eq!(cache.bytes_of(&key(2)), Some(10 * 10 * 4 * 3));
        assert_eq!(cache.used_bytes(), 20_000 + 1_200);
    }

    #[test]
    fn evicts_lru_under_budget_pressure_and_never_exceeds_cap() {
        // Each 10x10 texture costs 400 bytes; cap fits exactly 3.
        let cap = 1_200;
        let mut cache = TextureBudgetCache::new(cap);
        for n in 1..=3 {
            assert!(cache.insert(key(n), 10, 10, n).unwrap().is_empty());
        }
        assert_eq!(cache.used_bytes(), cap);

        // Touch 1 so 2 becomes the LRU entry.
        assert_eq!(cache.get(&key(1)), Some(&1));
        let evicted = cache.insert(key(4), 10, 10, 4).unwrap();
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].key, key(2));
        assert_eq!(evicted[0].value, 2);
        assert_eq!(evicted[0].bytes, 400);
        assert!(cache.used_bytes() <= cap);

        // A 20x10 texture (800 bytes) must evict the two LRU entries (3, then 1).
        let evicted = cache.insert(key(5), 20, 10, 5).unwrap();
        let keys: Vec<_> = evicted.iter().map(|e| e.key.clone()).collect();
        assert_eq!(keys, vec![key(3), key(1)]);
        assert_eq!(cache.used_bytes(), 1_200);
        assert_eq!(
            cache.keys_mru().cloned().collect::<Vec<_>>(),
            vec![key(5), key(4)]
        );

        // Randomised-ish stress: the invariant holds after every insert.
        for n in 10..200u64 {
            let w = (n % 17 + 1) as u32;
            let h = (n % 13 + 1) as u32;
            let _ = cache.insert(key(n), w, h, n);
            assert!(cache.used_bytes() <= cap, "budget exceeded at {n}");
            let sum: usize = cache.keys_mru().map(|k| cache.bytes_of(k).unwrap()).sum();
            assert_eq!(sum, cache.used_bytes());
        }
    }

    #[test]
    fn rejects_textures_larger_than_whole_budget_without_evicting() {
        let mut cache = TextureBudgetCache::new(1_000);
        cache.insert(key(1), 10, 10, 1).unwrap();
        let err = cache.insert(key(2), 100, 100, 2).unwrap_err();
        assert_eq!(err.bytes, 40_000);
        assert_eq!(err.value, 2);
        assert!(cache.contains(&key(1)));
        assert_eq!(cache.used_bytes(), 400);
    }

    #[test]
    fn replacing_a_key_returns_old_value_and_recharges() {
        let mut cache = TextureBudgetCache::new(10_000);
        cache.insert(key(1), 10, 10, "small").unwrap();
        let evicted = cache.insert(key(1), 20, 20, "big").unwrap();
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].value, "small");
        assert_eq!(cache.used_bytes(), 1_600);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn shrinking_budget_evicts_and_remove_clear_release_bytes() {
        let mut cache = TextureBudgetCache::new(4_000);
        for n in 1..=4 {
            cache.insert(key(n), 10, 25, n).unwrap(); // 1000 bytes each
        }
        cache.touch(&key(1));
        let evicted = cache.set_capacity_bytes(2_000);
        let keys: Vec<_> = evicted.iter().map(|e| e.key.clone()).collect();
        assert_eq!(keys, vec![key(2), key(3)]);
        assert_eq!(cache.used_bytes(), 2_000);

        assert_eq!(cache.remove(&key(4)).unwrap().bytes, 1_000);
        assert_eq!(cache.used_bytes(), 1_000);
        assert_eq!(cache.clear().len(), 1);
        assert_eq!(cache.used_bytes(), 0);
        assert!(cache.is_empty());
    }

    #[test]
    fn decoded_media_is_charged_across_all_frames() {
        let frame = |w, h| DecodedFrame {
            width: w,
            height: h,
            rgba: Arc::new(vec![0; (w * h * 4) as usize]),
            delay_ms: 50,
        };
        let anim = Arc::new(DecodedMedia::Animated {
            width: 8,
            height: 8,
            frames: vec![frame(8, 8), frame(8, 8)],
        });
        let mut cache = TextureBudgetCache::new(1_000);
        cache.insert_decoded(key(1), anim).unwrap();
        assert_eq!(cache.used_bytes(), 8 * 8 * 4 * 2);
    }
}
