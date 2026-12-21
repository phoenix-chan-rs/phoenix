//! Bounded in-memory LRU caches backed by `std::collections`.

use std::borrow::Borrow;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

use bytes::Bytes;

/// Entry-count bounded LRU cache for threads and similar keyed records.
#[derive(Debug)]
pub(crate) struct LruCache<K, V> {
    capacity: usize,
    entries: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K, V> LruCache<K, V>
where
    K: Eq + Hash + Clone,
{
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: HashMap::with_capacity(capacity),
            order: VecDeque::with_capacity(capacity),
        }
    }

    pub(crate) fn get<Q>(&mut self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        if !self.entries.contains_key(key) {
            return None;
        }
        let owned_key = self.entries.get_key_value(key).map(|(k, _)| k.clone())?;
        self.touch(&owned_key);
        self.entries.get(key)
    }

    pub(crate) fn insert(&mut self, key: K, value: V) {
        if self.capacity == 0 {
            return;
        }
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), value);
            self.touch(&key);
            return;
        }
        while self.entries.len() >= self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }

    pub(crate) fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let removed = self.entries.remove(key);
        if removed.is_some() {
            self.order.retain(|k| k.borrow() != key);
        }
        removed
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    fn touch(&mut self, key: &K) {
        self.order.retain(|k| k != key);
        self.order.push_back(key.clone());
    }
}

#[derive(Debug, Clone)]
struct MediaEntry {
    bytes: Bytes,
    content_type: String,
}

/// Byte-bounded LRU cache for thumbnails and small media files.
#[derive(Debug)]
pub(crate) struct ByteLruCache {
    max_bytes: usize,
    max_entry_bytes: usize,
    total_bytes: usize,
    entries: HashMap<String, MediaEntry>,
    order: VecDeque<String>,
}

impl ByteLruCache {
    pub(crate) fn new(max_bytes: usize, max_entry_bytes: usize) -> Self {
        Self {
            max_bytes,
            max_entry_bytes,
            total_bytes: 0,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub(crate) fn get(&mut self, key: &str) -> Option<(Bytes, String)> {
        if self.entries.contains_key(key) {
            self.order.retain(|k| k != key);
            self.order.push_back(key.to_owned());
            let entry = &self.entries[key];
            Some((entry.bytes.clone(), entry.content_type.clone()))
        } else {
            None
        }
    }

    pub(crate) fn insert(&mut self, key: String, bytes: Bytes, content_type: String) {
        let size = bytes.len();
        let entry_cap = self.max_entry_bytes.min(self.max_bytes);
        if self.max_bytes == 0 || size > entry_cap {
            return;
        }

        if let Some(existing) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(existing.bytes.len());
            self.order.retain(|k| k != &key);
        }

        while self.total_bytes.saturating_add(size) > self.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
            }
        }

        self.total_bytes = self.total_bytes.saturating_add(size);
        self.order.push_back(key.clone());
        self.entries.insert(
            key,
            MediaEntry {
                bytes,
                content_type,
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_evicts_least_recently_used() {
        let mut cache = LruCache::new(2);
        cache.insert("a", 1);
        cache.insert("b", 2);
        assert_eq!(cache.get(&"a"), Some(&1)); // a is now MRU, b is LRU
        cache.insert("c", 3); // evicts b
        assert_eq!(cache.get(&"b"), None);
        assert_eq!(cache.get(&"a"), Some(&1));
        assert_eq!(cache.get(&"c"), Some(&3));
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn byte_lru_evicts_to_stay_within_budget() {
        let mut cache = ByteLruCache::new(10, 10);
        cache.insert(
            "k1".into(),
            Bytes::from_static(b"1234"),
            "image/jpeg".into(),
        );
        cache.insert(
            "k2".into(),
            Bytes::from_static(b"5678"),
            "image/jpeg".into(),
        );
        assert_eq!(cache.total_bytes(), 8);
        // Touch k1 so k2 is LRU
        assert!(cache.get("k1").is_some());
        cache.insert("k3".into(), Bytes::from_static(b"abcd"), "image/png".into());
        assert!(cache.get("k2").is_none());
        assert!(cache.get("k1").is_some());
        assert!(cache.get("k3").is_some());
        assert_eq!(cache.total_bytes(), 8);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn byte_lru_skips_oversized_entries() {
        let mut cache = ByteLruCache::new(100, 10);
        cache.insert(
            "big".into(),
            Bytes::from(vec![0u8; 11]),
            "video/webm".into(),
        );
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.total_bytes(), 0);
    }
}
