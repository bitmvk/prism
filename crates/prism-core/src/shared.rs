use crate::cost::{Cost, pay};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub struct Shared<T>(Arc<Held<T>>);

#[derive(Clone, Default)]
struct Held<T> {
    value: T,
    content_hash: OnceLock<u64>,
}

impl<T> Shared<T> {
    pub fn new(value: T) -> Self {
        Self(Arc::new(Held {
            value,
            content_hash: OnceLock::new(),
        }))
    }

    pub fn same(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }
}

impl<T: Clone> Shared<T> {
    pub fn make_mut(&mut self, copy: Cost) -> &mut T {
        if Arc::strong_count(&self.0) > 1 {
            pay(copy);
        }
        let held = Arc::make_mut(&mut self.0);
        held.content_hash.take();
        &mut held.value
    }
}

impl<T: Serialize> Shared<T> {
    pub fn memoized_content_hash(&self) -> u64 {
        use crate::util::ContentHash;
        *self
            .0
            .content_hash
            .get_or_init(|| self.0.value.content_hash())
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> std::ops::Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0.value
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for Shared<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Shared").field(&self.0.value).finish()
    }
}

impl<T: PartialEq> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        Self::same(self, other) || self.0.value == other.0.value
    }
}

impl<T> From<T> for Shared<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl<T: Serialize> Serialize for Shared<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match crate::util::content_hash::is_feeding_a_content_hash() {
            true => crate::util::content_hash::feed_memoized(s, self.memoized_content_hash()),
            false => self.0.value.serialize(s),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Shared<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        T::deserialize(d).map(Self::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::ContentHash;

    #[test]
    fn a_shared_value_hashes_like_an_equal_one_held_apart() {
        let a = Shared::new(vec![1.0f32, 2.0]);
        let b = Shared::new(vec![1.0f32, 2.0]);
        assert_eq!((1u8, &a).content_hash(), (1u8, &b).content_hash());
        assert_ne!(
            (1u8, &a).content_hash(),
            (1u8, Shared::new(vec![1.0f32, 3.0])).content_hash()
        );
    }

    #[test]
    fn writing_through_a_shared_value_forgets_its_memoized_hash() {
        let mut a = Shared::new(vec![1u32]);
        let before = a.memoized_content_hash();
        a.make_mut(Cost::ParamsCopiedOnWrite).push(2);
        assert_ne!(a.memoized_content_hash(), before);
        assert_eq!(
            a.memoized_content_hash(),
            Shared::new(vec![1u32, 2]).memoized_content_hash()
        );
    }

    #[test]
    fn a_shared_value_still_saves_as_its_content() {
        let a = Shared::new(vec![1u32, 2]);
        a.memoized_content_hash();
        assert_eq!(serde_json::to_string(&a).unwrap(), "[1,2]");
    }
}
