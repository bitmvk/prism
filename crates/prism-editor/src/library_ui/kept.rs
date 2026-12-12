use crate::test_seam::{self, Seen};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_KEPT_VERSION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct KeptVersion(u64);

pub(crate) struct Kept<K, V> {
    computing: Seen,
    slot: RefCell<Option<(K, KeptVersion, Rc<V>)>>,
}

impl<K: PartialEq, V> Kept<K, V> {
    pub(crate) fn new(computing: Seen) -> Self {
        Self { computing, slot: RefCell::new(None) }
    }

    pub(crate) fn get(&self, key: K, compute: impl FnOnce() -> V) -> (KeptVersion, Rc<V>) {
        if let Some((kept, version, value)) = &*self.slot.borrow()
            && *kept == key
        {
            return (*version, value.clone());
        }
        test_seam::note(self.computing);
        let value = Rc::new(compute());
        let version = KeptVersion(NEXT_KEPT_VERSION.fetch_add(1, Ordering::Relaxed));
        *self.slot.borrow_mut() = Some((key, version, value.clone()));
        (version, value)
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
        let (first, _) = get(1);
        assert_eq!(get(1).0, first);
        assert_eq!(computed.get(), 1, "the same key is not computed again");
        let (second, value) = get(2);
        assert_eq!((*value, computed.get()), (2, 2));
        assert_ne!(get(1).0, first, "a value computed again is a new version");
        assert_ne!(second, first);
    }
}
