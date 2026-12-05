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
///
/// O(1) `put`/`get`/evict: a `HashMap` maps each key to a node index in a doubly linked
/// list (stored in a `Vec` with a free list), so evicting the least-recently-used entry
/// and touching a hit never scan the whole cache (the previous `Vec::retain`/`remove(0)`
/// implementation was O(n), which thrashed once render working sets passed their budget).
pub struct Lru<K, V> {
    map: std::collections::HashMap<K, usize>,
    entries: Vec<Option<Entry<K, V>>>,
    free: Vec<usize>,
    /// Most-recently-used end of the list; `NIL` when empty.
    head: usize,
    /// Least-recently-used end; `NIL` when empty.
    tail: usize,
    bytes: u64,
    budget: u64,
}

struct Entry<K, V> {
    key: K,
    value: V,
    bytes: u64,
    prev: usize,
    next: usize,
}

const NIL: usize = usize::MAX;

impl<K: Eq + Hash + Clone, V: Clone> Lru<K, V> {
    pub fn new(budget: u64) -> Self {
        Self {
            map: Default::default(),
            entries: Vec::new(),
            free: Vec::new(),
            head: NIL,
            tail: NIL,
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
        let idx = *self.map.get(k)?;
        let v = self.entries[idx].as_ref()?.value.clone();
        self.detach(idx);
        self.push_front(idx);
        Some(v)
    }

    pub fn contains(&self, k: &K) -> bool {
        self.map.contains_key(k)
    }

    pub fn put(&mut self, k: K, v: V, bytes: u64) {
        if let Some(&idx) = self.map.get(&k) {
            // Replace in place, then refresh to the front.
            let slot = self.entries[idx].as_mut().unwrap();
            self.bytes -= slot.bytes;
            slot.value = v;
            slot.bytes = bytes;
            self.bytes += bytes;
            self.detach(idx);
            self.push_front(idx);
        } else {
            let idx = self.free.pop().unwrap_or_else(|| {
                self.entries.push(None);
                self.entries.len() - 1
            });
            self.entries[idx] = Some(Entry {
                key: k.clone(),
                value: v,
                bytes,
                prev: NIL,
                next: NIL,
            });
            self.map.insert(k, idx);
            self.bytes += bytes;
            self.push_front(idx);
        }
        self.evict();
    }

    /// Drops every entry whose key does not satisfy `keep`.
    pub fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        let mut drop = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            if let Some(e) = e
                && !keep(&e.key)
            {
                drop.push(i);
            }
        }
        for i in drop {
            self.remove(i);
        }
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.entries.clear();
        self.free.clear();
        self.head = NIL;
        self.tail = NIL;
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

    /// Removes `idx` from the list, frees its slot and subtracts its bytes.
    fn remove(&mut self, idx: usize) {
        self.detach(idx);
        if let Some(e) = self.entries[idx].take() {
            self.map.remove(&e.key);
            self.bytes -= e.bytes;
        }
        self.free.push(idx);
    }

    fn detach(&mut self, idx: usize) {
        let (prev, next) = {
            let e = self.entries[idx].as_ref().unwrap();
            (e.prev, e.next)
        };
        if prev == NIL {
            self.head = next;
        } else {
            self.entries[prev].as_mut().unwrap().next = next;
        }
        if next == NIL {
            self.tail = prev;
        } else {
            self.entries[next].as_mut().unwrap().prev = prev;
        }
    }

    fn push_front(&mut self, idx: usize) {
        let e = self.entries[idx].as_mut().unwrap();
        e.prev = NIL;
        e.next = self.head;
        if self.head == NIL {
            self.tail = idx;
        } else {
            self.entries[self.head].as_mut().unwrap().prev = idx;
        }
        self.head = idx;
    }

    /// Drops least-recently-used entries over budget (always keeps the newest one).
    fn evict(&mut self) {
        while self.bytes > self.budget && self.map.len() > 1 {
            let old = self.tail;
            self.remove(old);
        }
    }
}

/// Locks a mutex even when a thread panicked while holding it. The engine catches panics
/// from renders (a tile batch, a background job) and goes on; its locks guard caches and
/// counters that stay usable, so a later lock must not turn one caught panic into a crash
/// (`lock().unwrap()` would panic on the poisoned mutex, on whatever thread is next).
pub trait LockExt<T: ?Sized> {
    fn lock_ok(&self) -> std::sync::MutexGuard<'_, T>;
}

impl<T: ?Sized> LockExt<T> for std::sync::Mutex<T> {
    fn lock_ok(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod lock_tests {
    use super::LockExt;
    use std::sync::{Arc, Mutex};

    /// A panic while a lock is held (a render the engine caught) leaves the lock usable.
    #[test]
    fn a_lock_poisoned_by_a_caught_panic_still_locks() {
        let m = Arc::new(Mutex::new(1));
        let m2 = m.clone();
        let _ = std::thread::spawn(move || {
            let _g = m2.lock_ok();
            panic!("a render panicked under the lock");
        })
        .join();
        assert!(m.is_poisoned());
        *m.lock_ok() += 1;
        assert_eq!(*m.lock_ok(), 2);
    }
}
