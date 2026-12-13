use crate::params::BlobRef;
use crate::shared::Shared;
use crate::tool::Blob;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
pub struct BlobContent(BlobRef);

#[derive(Clone, Debug)]
struct Stored {
    blob: Arc<Blob>,
    content: BlobContent,
}

impl PartialEq for Stored {
    fn eq(&self, other: &Self) -> bool {
        self.content == other.content
    }
}

impl Stored {
    fn of(blob: Blob) -> Self {
        let content = BlobContent(blob.content_ref());
        Self {
            blob: Arc::new(blob),
            content,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blobs(Shared<BTreeMap<BlobRef, Stored>>);

impl Blobs {
    pub(crate) fn from_saved(blobs: BTreeMap<BlobRef, Blob>) -> Self {
        Self(Shared::new(
            blobs.into_iter().map(|(r, b)| (r, Stored::of(b))).collect(),
        ))
    }

    fn stored_mut(&mut self) -> &mut BTreeMap<BlobRef, Stored> {
        self.0.make_mut(crate::cost::Cost::BlobsCopiedOnWrite)
    }

    pub(crate) fn put(&mut self, blob: Blob) -> BlobRef {
        let stored = Stored::of(blob);
        let r = stored.content.0.clone();
        if self.0.get(&r) != Some(&stored) {
            self.stored_mut().insert(r.clone(), stored);
        }
        r
    }

    pub(crate) fn content_of(&self, r: &BlobRef) -> Option<&BlobContent> {
        self.0.get(r).map(|s| &s.content)
    }

    pub(crate) fn merge(&mut self, other: &Blobs) {
        let missing: Vec<(BlobRef, Stored)> = other
            .0
            .iter()
            .filter(|(r, b)| self.0.get(*r) != Some(*b))
            .map(|(r, b)| (r.clone(), b.clone()))
            .collect();
        if !missing.is_empty() {
            self.stored_mut().extend(missing);
        }
    }

    pub(crate) fn retain_referenced(&mut self, referenced: &BTreeSet<BlobRef>) {
        if self.0.keys().any(|r| !referenced.contains(r)) {
            self.stored_mut().retain(|r, _| referenced.contains(r));
        }
    }

    pub fn get(&self, r: &BlobRef) -> Option<&Blob> {
        self.0.get(r).map(|s| &*s.blob)
    }

    pub(crate) fn shared(&self, r: &BlobRef) -> Option<(BlobContent, Arc<Blob>)> {
        self.0.get(r).map(|s| (s.content.clone(), s.blob.clone()))
    }

    pub fn contains(&self, r: &BlobRef) -> bool {
        self.0.contains_key(r)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&BlobRef, &Blob)> {
        self.0.iter().map(|(r, s)| (r, &*s.blob))
    }

    #[cfg(test)]
    pub(crate) fn shares_pixels_with(&self, other: &Blobs, r: &BlobRef) -> bool {
        matches!((self.0.get(r), other.0.get(r)), (Some(a), Some(b)) if Arc::ptr_eq(&a.blob, &b.blob))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::BlobData;

    fn one_value(v: f32) -> Blob {
        Blob {
            width: 1,
            height: 1,
            channels: 1,
            data: BlobData::F32(vec![v]),
        }
    }

    #[test]
    fn blobs_saved_under_one_name_are_keyed_by_what_they_hold() {
        let name = BlobRef("named-by-hand".into());
        let saved = |v| Blobs::from_saved(BTreeMap::from([(name.clone(), one_value(v))]));
        let (a, b, again) = (saved(0.25), saved(0.75), saved(0.25));
        assert_ne!(a.content_of(&name), b.content_of(&name));
        assert_eq!(a.content_of(&name), again.content_of(&name));
        let mut put = Blobs::default();
        let r = put.put(one_value(0.25));
        assert_eq!(
            put.content_of(&r),
            a.content_of(&name),
            "a blob put by content has the same key as one loaded by name"
        );
    }

    #[test]
    fn stores_compare_by_the_content_key_without_reading_pixels() {
        let name = BlobRef("named-by-hand".into());
        let mut same_key_other_pixels =
            Blobs::from_saved(BTreeMap::from([(name.clone(), one_value(0.25))]));
        let original = same_key_other_pixels.clone();
        let stored = same_key_other_pixels
            .stored_mut()
            .get_mut(&name)
            .expect("the blob just saved");
        stored.blob = Arc::new(one_value(0.75));
        assert_eq!(
            same_key_other_pixels, original,
            "two stores holding one content key are equal whatever the pixels behind it"
        );
        assert_ne!(
            Blobs::from_saved(BTreeMap::from([(name, one_value(0.75))])),
            original
        );
    }
}
