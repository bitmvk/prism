use super::{Library, Photo, PhotoId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

pub(crate) const MAX_TAG_NAME_CHARS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct TagId(u32);

impl TagId {
    #[cfg(test)]
    pub(crate) const fn for_test(n: u32) -> Self {
        Self(n)
    }
}

impl std::fmt::Display for TagId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::str::FromStr for TagId {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct TagName(String);

impl TagName {
    pub(crate) fn typed(text: &str) -> Option<Self> {
        let one_space_between_words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let name: String = one_space_between_words
            .chars()
            .take(MAX_TAG_NAME_CHARS)
            .collect();
        let name = name.trim_end();
        (!name.is_empty()).then(|| Self(name.to_string()))
    }

    pub(crate) fn ignoring_case(&self) -> String {
        self.0.to_lowercase()
    }

    pub(crate) fn names_the_same_tag_as(&self, other: &Self) -> bool {
        self.ignoring_case() == other.ignoring_case()
    }
}

impl std::fmt::Display for TagName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Tag {
    pub(crate) id: TagId,
    pub(crate) name: TagName,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Tags {
    last_used_first: Vec<Tag>,
}

impl Tags {
    pub(crate) fn is_empty(&self) -> bool {
        self.last_used_first.is_empty()
    }

    pub(crate) fn last_used_first(&self) -> &[Tag] {
        &self.last_used_first
    }

    pub(crate) fn get(&self, id: TagId) -> Option<&Tag> {
        self.last_used_first.iter().find(|t| t.id == id)
    }

    pub(crate) fn named(&self, name: &TagName) -> Option<&Tag> {
        self.last_used_first
            .iter()
            .find(|t| t.name.names_the_same_tag_as(name))
    }

    pub(crate) fn by_name(&self) -> Vec<&Tag> {
        let mut tags: Vec<&Tag> = self.last_used_first.iter().collect();
        tags.sort_by_cached_key(|t| t.name.ignoring_case());
        tags
    }

    fn was_used(&mut self, id: TagId) {
        if let Some(at) = self.last_used_first.iter().position(|t| t.id == id) {
            self.last_used_first[..=at].rotate_right(1);
        }
    }

    fn id_for(&mut self, name: &TagName) -> TagId {
        if let Some(tag) = self.named(name) {
            return tag.id;
        }
        let highest = self.last_used_first.iter().map(|t| t.id.0).max();
        let id = TagId(highest.unwrap_or(0) + 1);
        self.last_used_first.insert(
            0,
            Tag {
                id,
                name: name.clone(),
            },
        );
        id
    }

    fn remove(&mut self, id: TagId) {
        self.last_used_first.retain(|t| t.id != id);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TagsBefore {
    tags: Tags,
    photos: Vec<(PhotoId, BTreeSet<TagId>)>,
}

impl TagsBefore {
    pub(crate) fn photos_changed(&self) -> usize {
        self.photos.len()
    }
}

impl Library {
    pub(crate) fn tags(&self) -> &Tags {
        &self.tags
    }

    pub(crate) fn add_tags(&mut self, ids: &[PhotoId], tags: &[TagId]) -> TagsBefore {
        let before = self.tags.clone();
        self.add_tags_since(before, ids, tags)
    }

    pub(crate) fn add_tag_named(&mut self, ids: &[PhotoId], name: &TagName) -> (TagId, TagsBefore) {
        let before = self.tags.clone();
        let tag = self.tags.id_for(name);
        (tag, self.add_tags_since(before, ids, &[tag]))
    }

    fn add_tags_since(&mut self, before: Tags, ids: &[PhotoId], tags: &[TagId]) -> TagsBefore {
        let known: Vec<TagId> = tags
            .iter()
            .copied()
            .filter(|&t| self.tags.get(t).is_some())
            .collect();
        for &tag in known.iter().rev() {
            self.tags.was_used(tag);
        }
        let tagged: HashSet<PhotoId> = ids.iter().copied().collect();
        self.retag(
            before,
            |p| tagged.contains(&p.id) && !known.iter().all(|t| p.tags.contains(t)),
            |tags| tags.extend(&known),
        )
    }

    pub(crate) fn remove_tag(&mut self, ids: &[PhotoId], tag: TagId) -> TagsBefore {
        let untagged: HashSet<PhotoId> = ids.iter().copied().collect();
        self.retag(
            self.tags.clone(),
            |p| untagged.contains(&p.id) && p.tags.contains(&tag),
            |tags| {
                tags.remove(&tag);
            },
        )
    }

    pub(crate) fn delete_tag(&mut self, tag: TagId) -> TagsBefore {
        let before = self.tags.clone();
        self.tags.remove(tag);
        self.retag(
            before,
            |p| p.tags.contains(&tag),
            |tags| {
                tags.remove(&tag);
            },
        )
    }

    pub(crate) fn rename_tag_or_merge_into_its_namesake(
        &mut self,
        tag: TagId,
        name: &TagName,
    ) -> TagsBefore {
        let before = self.tags.clone();
        match self.tags.named(name).map(|t| t.id).filter(|&t| t != tag) {
            Some(namesake) => {
                self.tags.remove(tag);
                self.retag(
                    before,
                    |p| p.tags.contains(&tag),
                    |tags| {
                        tags.remove(&tag);
                        tags.insert(namesake);
                    },
                )
            }
            None => {
                let renamed = self.tags.last_used_first.iter_mut().find(|t| t.id == tag);
                if let Some(t) = renamed {
                    t.name = name.clone();
                }
                self.retag(before, |_| false, |_| {})
            }
        }
    }

    pub(crate) fn put_the_tags_back(&mut self, before: TagsBefore) {
        self.tags = before.tags;
        let mut tags_of: HashMap<PhotoId, BTreeSet<TagId>> = before.photos.into_iter().collect();
        for photos in [&mut self.photos, &mut self.set_aside] {
            if !photos.iter().any(|p| tags_of.contains_key(&p.id)) {
                continue;
            }
            for p in Arc::make_mut(photos) {
                if let Some(tags) = tags_of.remove(&p.id) {
                    p.tags = tags;
                }
            }
        }
        self.photos_changed();
        self.save();
    }

    fn retag(
        &mut self,
        tags: Tags,
        would_change: impl Fn(&Photo) -> bool,
        change: impl Fn(&mut BTreeSet<TagId>),
    ) -> TagsBefore {
        let mut photos_before = Vec::new();
        for photos in [&mut self.photos, &mut self.set_aside] {
            let changing: Vec<usize> = (0..photos.len())
                .filter(|&at| would_change(&photos[at]))
                .collect();
            if changing.is_empty() {
                continue;
            }
            let photos = Arc::make_mut(photos);
            for at in changing {
                let p = &mut photos[at];
                photos_before.push((p.id, p.tags.clone()));
                change(&mut p.tags);
            }
        }
        let before = TagsBefore {
            tags,
            photos: photos_before,
        };
        if !before.photos.is_empty() || before.tags != self.tags {
            self.photos_changed();
            self.save();
        }
        before
    }
}

#[cfg(test)]
mod tests {
    use super::super::OncePlaced;
    use super::super::tests::temp_dir;
    use super::*;

    fn name(typed: &str) -> TagName {
        TagName::typed(typed).expect("a name")
    }

    fn with_photos(dir: Option<&std::path::Path>, uris: &[&str]) -> (Library, Vec<PhotoId>) {
        let mut lib = Library::load(dir, &crate::jobs::AppWake::default());
        let pairs: Vec<(String, String)> = uris
            .iter()
            .map(|u| (u.to_string(), format!("{u}.jpg")))
            .collect();
        let ids = lib.import(&pairs, 0, OncePlaced::Nothing);
        (lib, ids)
    }

    fn names_on(lib: &Library, id: PhotoId) -> Vec<String> {
        let on = &lib.get(id).expect("the photo").tags;
        lib.tags()
            .by_name()
            .into_iter()
            .filter(|t| on.contains(&t.id))
            .map(|t| t.name.to_string())
            .collect()
    }

    #[test]
    fn a_typed_name_is_trimmed_and_an_empty_one_is_no_name() {
        assert_eq!(name("  Goa   trip ").to_string(), "Goa trip");
        assert_eq!(TagName::typed("  "), None);
        assert_eq!(
            name(&"a".repeat(MAX_TAG_NAME_CHARS + 5)).to_string().len(),
            MAX_TAG_NAME_CHARS
        );
    }

    #[test]
    fn a_name_in_another_case_is_the_same_tag() {
        let (mut lib, ids) = with_photos(None, &["a", "b"]);
        let (goa, _) = lib.add_tag_named(&ids[..1], &name("Goa"));
        let (again, _) = lib.add_tag_named(&ids[1..], &name("goa"));
        assert_eq!(goa, again);
        assert_eq!(names_on(&lib, ids[1]), ["Goa"]);
    }

    #[test]
    fn tags_and_photos_set_aside_are_read_back_from_the_disk() {
        let dir = temp_dir("tags");
        let (mut lib, ids) = with_photos(Some(&dir), &["a", "b"]);
        lib.add_tag_named(&ids, &name("Goa"));
        lib.set_aside(&ids[..1]);
        lib.flush();
        let (mut again, added) = with_photos(Some(&dir), &["a", "b"]);
        assert!(added.is_empty(), "a photo set aside is not imported again");
        assert!(again.get(ids[0]).is_none());
        assert_eq!(names_on(&again, ids[1]), ["Goa"]);
        assert_eq!(again.restore_uris(["a"]), [ids[0]]);
        assert_eq!(names_on(&again, ids[0]), ["Goa"], "it comes back tagged");
        again.flush();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undoing_a_tag_added_to_photos_that_partly_had_it_restores_each_photo() {
        let (mut lib, ids) = with_photos(None, &["a", "b"]);
        let (goa, _) = lib.add_tag_named(&ids[..1], &name("Goa"));
        let before = lib.add_tags(&ids, &[goa]);
        assert_eq!(before.photos_changed(), 1);
        lib.put_the_tags_back(before);
        assert_eq!(names_on(&lib, ids[0]), ["Goa"]);
        assert!(names_on(&lib, ids[1]).is_empty());
    }

    #[test]
    fn renaming_onto_another_tag_merges_them_and_undo_parts_them() {
        let (mut lib, ids) = with_photos(None, &["a", "b"]);
        let (beach, _) = lib.add_tag_named(&ids[..1], &name("Beach"));
        lib.add_tag_named(&ids[1..], &name("Sea"));
        let before = lib.rename_tag_or_merge_into_its_namesake(beach, &name("sea"));
        assert_eq!(names_on(&lib, ids[0]), ["Sea"]);
        assert_eq!(lib.tags().last_used_first().len(), 1);
        lib.put_the_tags_back(before);
        assert_eq!(names_on(&lib, ids[0]), ["Beach"]);
    }

    #[test]
    fn a_deleted_tag_leaves_photos_set_aside_too() {
        let (mut lib, ids) = with_photos(None, &["a"]);
        let (goa, _) = lib.add_tag_named(&ids, &name("Goa"));
        lib.set_aside(&ids);
        lib.delete_tag(goa);
        lib.restore(&ids);
        assert!(lib.get(ids[0]).unwrap().tags.is_empty());
    }

    #[test]
    fn a_change_of_tags_copies_only_a_list_that_has_a_photo_to_change() {
        let (mut lib, ids) = with_photos(None, &["a", "b"]);
        let (goa, _) = lib.add_tag_named(&ids[..1], &name("Goa"));
        lib.set_aside(&ids[1..]);
        let (shown, set_aside) = (lib.photos.clone(), lib.set_aside.clone());
        let again = lib.add_tags(&ids[..1], &[goa]);
        lib.remove_tag(&ids[1..], goa);
        lib.rename_tag_or_merge_into_its_namesake(goa, &name("Beach"));
        lib.put_the_tags_back(again);
        assert!(Arc::ptr_eq(&shown, &lib.photos));
        let before = lib.delete_tag(goa);
        assert_eq!(before.photos_changed(), 1);
        assert!(!Arc::ptr_eq(&shown, &lib.photos));
        assert!(Arc::ptr_eq(&set_aside, &lib.set_aside));
    }

    #[test]
    fn the_last_used_tag_comes_first() {
        let (mut lib, ids) = with_photos(None, &["a"]);
        let (goa, _) = lib.add_tag_named(&ids, &name("Goa"));
        let (sea, _) = lib.add_tag_named(&ids, &name("Sea"));
        let order = |lib: &Library| -> Vec<TagId> {
            lib.tags().last_used_first().iter().map(|t| t.id).collect()
        };
        assert_eq!(order(&lib), [sea, goa]);
        lib.add_tags(&ids, &[goa]);
        assert_eq!(order(&lib), [goa, sea]);
    }
}
