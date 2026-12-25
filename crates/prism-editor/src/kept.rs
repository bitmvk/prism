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
        Self {
            version: Version(NEXT_VERSION.fetch_add(1, Ordering::Relaxed)),
            value: Rc::new(value),
        }
    }

    pub(crate) fn version(&self) -> Version {
        self.version
    }
}

impl<V> Clone for Versioned<V> {
    fn clone(&self) -> Self {
        Self {
            version: self.version,
            value: self.value.clone(),
        }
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

impl<K: Clone, V> Kept<K, V> {
    pub(crate) fn last(&self) -> Option<(K, Versioned<V>)> {
        self.slot.borrow().clone()
    }
}

impl<K: PartialEq, V: PartialEq> Kept<K, V> {
    pub(crate) fn new(computing: Seen) -> Self {
        Self {
            computing,
            slot: RefCell::new(None),
        }
    }

    pub(crate) fn get(&self, key: K, compute: impl FnOnce() -> V) -> Versioned<V> {
        if let Some((kept, value)) = &*self.slot.borrow()
            && *kept == key
        {
            return value.clone();
        }
        test_seam::note(self.computing);
        let computed = compute();
        let mut slot = self.slot.borrow_mut();
        let value = match slot.take() {
            Some((_, old)) if *old == computed => old,
            _ => Versioned::new(computed),
        };
        *slot = Some((key, value.clone()));
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_value_is_computed_once_per_key_and_a_new_value_has_a_new_version() {
        let kept = Kept::new(Seen::LibraryShownComputed);
        let computed = std::cell::Cell::new(0);
        let get = |key: u8| {
            kept.get(key, || {
                computed.set(computed.get() + 1);
                key
            })
        };
        let first = get(1).version();
        assert_eq!(get(1).version(), first);
        assert_eq!(computed.get(), 1, "the same key is not computed again");
        let second = get(2);
        assert_eq!((*second, computed.get()), (2, 2));
        assert_ne!(
            second.version(),
            first,
            "a different value is a new version"
        );
    }

    #[test]
    fn a_value_computed_again_that_equals_the_kept_one_keeps_its_version() {
        let kept = Kept::new(Seen::LibraryShownComputed);
        let first = kept.get(1, || "same").version();
        assert_eq!(
            kept.get(2, || "same").version(),
            first,
            "a new key with the same value is the same version"
        );
        assert_ne!(kept.get(3, || "other").version(), first);
    }

    #[test]
    fn a_value_may_be_computed_from_what_the_same_kept_holds() {
        let kept = Kept::new(Seen::LibraryShownComputed);
        kept.get(1, || 10);
        let twice = kept.get(2, || *kept.get(1, || 10) * 2);
        assert_eq!(
            *twice, 20,
            "computing does not hold the kept value borrowed"
        );
    }
}
