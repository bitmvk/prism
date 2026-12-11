use crate::params::BlobRef;
use crate::tool::Blob;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blobs(BTreeMap<BlobRef, Arc<Blob>>);

impl Blobs {
    pub(crate) fn from_saved(blobs: BTreeMap<BlobRef, Blob>) -> Self {
        Self(blobs.into_iter().map(|(r, b)| (r, Arc::new(b))).collect())
    }

    pub(crate) fn put(&mut self, blob: Blob) -> BlobRef {
        let r = blob.content_ref();
        self.0.insert(r.clone(), Arc::new(blob));
        r
    }

    pub(crate) fn merge(&mut self, other: &Blobs) {
        self.0.extend(other.0.iter().map(|(r, b)| (r.clone(), b.clone())));
    }

    pub(crate) fn retain_referenced(&mut self, referenced: &BTreeSet<BlobRef>) {
        self.0.retain(|r, _| referenced.contains(r));
    }

    pub fn get(&self, r: &BlobRef) -> Option<&Blob> {
        self.0.get(r).map(|b| &**b)
    }

    pub(crate) fn shared(&self, r: &BlobRef) -> Option<Arc<Blob>> {
        self.0.get(r).cloned()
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
        self.0.iter().map(|(r, b)| (r, &**b))
    }

    #[cfg(test)]
    pub(crate) fn shares_pixels_with(&self, other: &Blobs, r: &BlobRef) -> bool {
        matches!((self.0.get(r), other.0.get(r)), (Some(a), Some(b)) if Arc::ptr_eq(a, b))
    }
}
