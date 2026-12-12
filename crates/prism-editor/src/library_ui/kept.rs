use crate::test_seam::{self, Seen};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_VERSION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Version(u64);

pub(crate) struct Versioned<V> {
    version: Version,
    value: Rc<V>,
}

impl<V> Versioned<V> {
    pub(crate) fn new(value: V) -> Self {
        Self { version: Version(NEXT_VERSION.fetch_add(1, Ordering::Relaxed)), value: Rc::new(value) }
    }

    pub(crate) fn version(&self) -> Version {
        self.version
    }
}

impl<V> Clone for Versioned<V> {
    fn clone(&self) -> Self {
        Self { version: self.version, value: self.value.clone() }
    }
}

impl<V: Default> Default for Versioned<V> {
    fn default() -> Self {
        Self::new(V::default())
    }
}

impl<V> std::ops::Deref for Versioned<V> {
    type Target = V;

    fn deref(&self) -> &V {
        &self.value
    }
}

pub(crate) struct Kept<K, V> {
    computing: Seen,
    slot: RefCell<Option<(K, Versioned<V>)>>,
}

impl<K: PartialEq, V> Kept<K, V> {
    pub(crate) fn new(computing: Seen) -> Self {
        Self { computing, slot: RefCell::new(None) }
    }

    pub(crate) fn get(&self, key: K, compute: impl FnOnce() -> V) -> Versioned<V> {
        if let Some((kept, value)) = &*self.slot.borrow()
            && *kept == key
        {
            return value.clone();
        }
        test_seam::note(self.computing);
        let value = Versioned::new(compute());
        *self.slot.borrow_mut() = Some((key, value.clone()));
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_value_is_computed_once_per_key_and_each_computation_has_its_own_version() {
        let kept = Kept::new(Seen::LibraryShownComputed);
        let computed = std::cell::Cell::new(0);
        let get = |key: u8| kept.get(key, || { computed.set(computed.get() + 1); key });
        let first = get(1).version();
        assert_eq!(get(1).version(), first);
        assert_eq!(computed.get(), 1, "the same key is not computed again");
        let second = get(2);
        assert_eq!((*second, computed.get()), (2, 2));
        assert_ne!(get(1).version(), first, "a value computed again is a new version");
        assert_ne!(second.version(), first);
    }
}
