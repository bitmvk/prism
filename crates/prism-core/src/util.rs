//! Small shared helpers.

use serde::Serialize;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Stable 64-bit hash of any serializable value (used for cache keys and blob ids).
pub fn hash_of<T: Serialize + ?Sized>(v: &T) -> u64 {
    let bytes = serde_json::to_vec(v).expect("serializable");
    hash_bytes(&bytes)
}

pub fn hash_bytes(b: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}

pub fn mix(a: u64, b: u64) -> u64 {
    let mut h = DefaultHasher::new();
    (a, b).hash(&mut h);
    h.finish()
}

/// Least-recently-used cache bounded by a byte budget (entries refresh on every hit).
pub struct Lru<K, V> {
    map: std::collections::HashMap<K, (V, u64)>,
    order: Vec<K>,
    bytes: u64,
    budget: u64,
}

impl<K: Eq + Hash + Clone, V: Clone> Lru<K, V> {
    pub fn new(budget: u64) -> Self {
        Self {
            map: Default::default(),
            order: Vec::new(),
            bytes: 0,
            budget,
        }
    }

    pub fn set_budget(&mut self, budget: u64) {
        self.budget = budget;
        self.evict();
    }

    pub fn budget(&self) -> u64 {
        self.budget
    }

    pub fn get(&mut self, k: &K) -> Option<V> {
        let v = self.map.get(k)?.0.clone();
        self.touch(k);
        Some(v)
    }

    pub fn contains(&self, k: &K) -> bool {
        self.map.contains_key(k)
    }

    pub fn put(&mut self, k: K, v: V, bytes: u64) {
        if let Some((_, old)) = self.map.insert(k.clone(), (v, bytes)) {
            self.bytes -= old;
        }
        self.bytes += bytes;
        self.touch(&k);
        self.evict();
    }

    /// Drops every entry whose key does not satisfy `keep`.
    pub fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        let mut freed = 0;
        self.map.retain(|k, (_, bytes)| {
            let keep = keep(k);
            if !keep {
                freed += *bytes;
            }
            keep
        });
        self.bytes -= freed;
        let map = &self.map;
        self.order.retain(|k| map.contains_key(k));
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.bytes = 0;
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    fn touch(&mut self, k: &K) {
        self.order.retain(|o| o != k);
        self.order.push(k.clone());
    }

    /// Drops least-recently-used entries over budget (always keeps the newest one).
    fn evict(&mut self) {
        while self.bytes > self.budget && self.order.len() > 1 {
            let old = self.order.remove(0);
            if let Some((_, b)) = self.map.remove(&old) {
                self.bytes -= b;
            }
        }
    }
}
