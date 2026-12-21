use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

pub(crate) mod content_hash;
pub use content_hash::ContentHash;
pub(crate) use content_hash::content_hash_of_bytes;

pub fn hash_bytes(b: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}

const GOLDEN_RATIO_64: u64 = 0x9e37_79b9_7f4a_7c15;

fn splitmix64_finalize(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

pub fn mix(a: u64, b: u64) -> u64 {
    let spread_a = splitmix64_finalize(a.wrapping_add(GOLDEN_RATIO_64));
    splitmix64_finalize(spread_a ^ b.wrapping_mul(GOLDEN_RATIO_64).rotate_left(29))
}

const ELEMENTS_WORTH_A_THREAD: usize = 1 << 16;

pub(crate) fn threads_worth_running(rows: usize, elements: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(elements / ELEMENTS_WORTH_A_THREAD)
        .clamp(1, rows.max(1))
}

pub(crate) fn for_each_row_in_parallel<R: Send>(
    rows: Vec<R>,
    elements_per_row: usize,
    visit: impl Fn(usize, R) + Sync,
) {
    let threads = threads_worth_running(rows.len(), rows.len() * elements_per_row);
    if threads == 1 {
        rows.into_iter()
            .enumerate()
            .for_each(|(y, row)| visit(y, row));
        return;
    }
    let rows_per_band = rows.len().div_ceil(threads);
    let visit = &visit;
    let mut rows = rows.into_iter().enumerate();
    std::thread::scope(|s| {
        loop {
            let band: Vec<(usize, R)> = rows.by_ref().take(rows_per_band).collect();
            if band.is_empty() {
                break;
            }
            s.spawn(move || band.into_iter().for_each(|(y, row)| visit(y, row)));
        }
    });
}

pub(crate) fn fill_rows_in_parallel<T: Send>(
    out: &mut [T],
    row_len: usize,
    fill_row: impl Fn(usize, &mut [T]) + Sync,
) {
    if out.is_empty() {
        return;
    }
    assert!(
        row_len > 0 && out.len().is_multiple_of(row_len),
        "rows of {row_len} tile an output of {} elements",
        out.len()
    );
    for_each_row_in_parallel(out.chunks_mut(row_len).collect(), row_len, fill_row);
}

pub(crate) fn fill_row_bands_in_parallel<T: Send>(
    out: &mut [T],
    row_len: usize,
    rows_per_band: usize,
    fill_band: impl Fn(Range<usize>, &mut [T]) + Sync,
) {
    if out.is_empty() {
        return;
    }
    assert!(
        row_len > 0 && rows_per_band > 0 && out.len().is_multiple_of(row_len),
        "bands of {rows_per_band} rows of {row_len} tile an output of {} elements",
        out.len()
    );
    let band_len = row_len * rows_per_band;
    for_each_row_in_parallel(
        out.chunks_mut(band_len).collect(),
        band_len,
        |band, rows: &mut [T]| {
            let first = band * rows_per_band;
            fill_band(first..first + rows.len() / row_len, rows);
        },
    );
}

pub struct Lru<K, V> {
    map: std::collections::HashMap<K, usize>,
    entries: Vec<Option<Entry<K, V>>>,
    free_slots: Vec<usize>,
    most_recent: usize,
    least_recent: usize,
    used_bytes: u64,
    budget_bytes: u64,
}

struct Entry<K, V> {
    key: K,
    value: std::sync::Arc<V>,
    bytes: u64,
    prev: usize,
    next: usize,
}

const NO_ENTRY: usize = usize::MAX;

impl<K: Eq + Hash + Clone, V> Lru<K, V> {
    pub fn new(budget_bytes: u64) -> Self {
        Self {
            map: Default::default(),
            entries: Vec::new(),
            free_slots: Vec::new(),
            most_recent: NO_ENTRY,
            least_recent: NO_ENTRY,
            used_bytes: 0,
            budget_bytes,
        }
    }

    pub fn set_budget(&mut self, budget_bytes: u64) {
        self.budget_bytes = budget_bytes;
        self.trim();
    }

    pub fn budget(&self) -> u64 {
        self.budget_bytes
    }

    pub fn get(&mut self, k: &K) -> Option<std::sync::Arc<V>> {
        let idx = *self.map.get(k)?;
        let v = self.entries[idx].as_ref()?.value.clone();
        self.unlink(idx);
        self.push_front(idx);
        Some(v)
    }

    pub fn contains(&self, k: &K) -> bool {
        self.map.contains_key(k)
    }

    pub fn put(&mut self, k: K, v: std::sync::Arc<V>, bytes: u64) {
        if let Some(&idx) = self.map.get(&k) {
            let slot = self.entries[idx].as_mut().unwrap();
            self.used_bytes -= slot.bytes;
            slot.value = v;
            slot.bytes = bytes;
            self.used_bytes += bytes;
            self.unlink(idx);
            self.push_front(idx);
        } else {
            let idx = self.free_slots.pop().unwrap_or_else(|| {
                self.entries.push(None);
                self.entries.len() - 1
            });
            self.entries[idx] = Some(Entry {
                key: k.clone(),
                value: v,
                bytes,
                prev: NO_ENTRY,
                next: NO_ENTRY,
            });
            self.map.insert(k, idx);
            self.used_bytes += bytes;
            self.push_front(idx);
        }
        self.trim();
    }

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
        self.free_slots.clear();
        self.most_recent = NO_ENTRY;
        self.least_recent = NO_ENTRY;
        self.used_bytes = 0;
    }

    pub fn bytes(&self) -> u64 {
        self.used_bytes
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    fn remove(&mut self, idx: usize) {
        self.unlink(idx);
        if let Some(e) = self.entries[idx].take() {
            self.map.remove(&e.key);
            self.used_bytes -= e.bytes;
        }
        self.free_slots.push(idx);
    }

    fn unlink(&mut self, idx: usize) {
        let (prev, next) = {
            let e = self.entries[idx].as_ref().unwrap();
            (e.prev, e.next)
        };
        if prev == NO_ENTRY {
            self.most_recent = next;
        } else {
            self.entries[prev].as_mut().unwrap().next = next;
        }
        if next == NO_ENTRY {
            self.least_recent = prev;
        } else {
            self.entries[next].as_mut().unwrap().prev = prev;
        }
    }

    fn push_front(&mut self, idx: usize) {
        let e = self.entries[idx].as_mut().unwrap();
        e.prev = NO_ENTRY;
        e.next = self.most_recent;
        if self.most_recent == NO_ENTRY {
            self.least_recent = idx;
        } else {
            self.entries[self.most_recent].as_mut().unwrap().prev = idx;
        }
        self.most_recent = idx;
    }

    pub fn trim(&mut self) {
        let mut idx = self.least_recent;
        while self.used_bytes > self.budget_bytes && idx != NO_ENTRY {
            let entry = self.entries[idx]
                .as_ref()
                .expect("the recency list links only live entries");
            let newer = entry.prev;
            if !is_held_outside(&entry.value) {
                self.remove(idx);
            }
            idx = newer;
        }
    }
}

fn is_held_outside<V>(value: &std::sync::Arc<V>) -> bool {
    const ONLY_THE_CACHE: usize = 1;
    std::sync::Arc::strong_count(value) > ONLY_THE_CACHE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filling_rows_in_parallel_hands_each_row_its_own_index() {
        for (rows, row_len) in [(0, 3), (1, 1), (7, 3), (300, ELEMENTS_WORTH_A_THREAD / 64)] {
            let mut out = vec![(usize::MAX, usize::MAX); rows * row_len];
            fill_rows_in_parallel(&mut out, row_len, |y, row| {
                row.iter_mut().enumerate().for_each(|(x, o)| *o = (x, y));
            });
            for (i, &(x, y)) in out.iter().enumerate() {
                assert_eq!((x, y), (i % row_len, i / row_len));
            }
        }
    }

    #[test]
    fn filling_row_bands_hands_each_band_the_rows_it_holds() {
        for (rows, row_len) in [(0, 3), (1, 1), (7, 3), (300, ELEMENTS_WORTH_A_THREAD / 64)] {
            let mut out = vec![(usize::MAX, usize::MAX); rows * row_len];
            fill_row_bands_in_parallel(&mut out, row_len, 4, |band, filled| {
                assert_eq!(filled.len(), band.len() * row_len);
                for (y, row) in band.zip(filled.chunks_mut(row_len)) {
                    row.iter_mut().enumerate().for_each(|(x, o)| *o = (x, y));
                }
            });
            for (i, &(x, y)) in out.iter().enumerate() {
                assert_eq!((x, y), (i % row_len, i / row_len));
            }
        }
    }

    #[test]
    fn mixing_depends_on_the_order_of_its_inputs() {
        assert_ne!(mix(1, 2), mix(2, 1));
        assert_ne!(mix(0, 0), mix(0, 1));
        assert_ne!(mix(0, 1), mix(1, 1));
        assert_eq!(mix(7, 9), mix(7, 9));
    }
}
