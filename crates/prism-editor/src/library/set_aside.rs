use super::{Library, Photo, PhotoId};
use std::collections::HashSet;
use std::sync::Arc;

impl Library {
    pub(crate) fn set_aside(&mut self, ids: &[PhotoId]) {
        let leaving: HashSet<PhotoId> = ids.iter().copied().collect();
        let left: Vec<Photo> = self
            .photos_mut()
            .extract_if(.., |p| leaving.contains(&p.id))
            .collect();
        if left.is_empty() {
            return;
        }
        for photo in &left {
            self.held.read_or_gone(photo.id);
        }
        Arc::make_mut(&mut self.set_aside).extend(left);
        self.reindex();
        self.photos_changed();
        self.save();
    }

    pub(crate) fn restore(&mut self, ids: &[PhotoId]) -> Vec<PhotoId> {
        let coming: HashSet<PhotoId> = ids.iter().copied().collect();
        self.restore_those(|p| coming.contains(&p.id))
    }

    pub(crate) fn restore_uris<'a>(
        &mut self,
        uris: impl IntoIterator<Item = &'a str>,
    ) -> Vec<PhotoId> {
        let coming: HashSet<&str> = uris.into_iter().collect();
        self.restore_those(|p| coming.contains(p.uri.as_str()))
    }

    fn restore_those(&mut self, comes_back: impl Fn(&Photo) -> bool) -> Vec<PhotoId> {
        if !self.set_aside.iter().any(&comes_back) {
            return Vec::new();
        }
        let back: Vec<Photo> = Arc::make_mut(&mut self.set_aside)
            .extract_if(.., |p| comes_back(p))
            .collect();
        let ids: Vec<PhotoId> = back.iter().map(|p| p.id).collect();
        self.photos_mut().splice(0..0, back);
        self.meta_to_read.extend(&ids);
        self.reindex();
        self.photos_changed();
        self.save();
        ids
    }

    pub(super) fn uris_set_aside(&self) -> HashSet<String> {
        self.set_aside.iter().map(|p| p.uri.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::OncePlaced;
    use super::super::tests::{pair, record};
    use super::*;
    use crate::document::ContentVersion;
    use prism_core::testing::temp_dir;

    #[test]
    fn a_photo_set_aside_comes_back_with_its_edits_even_after_a_restart() {
        let dir = temp_dir("set-aside-edits");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let ids = lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        let rec = record("photo-a");
        lib.note_opened(ids[0], &rec.source().id, true);
        lib.save_record(ids[0], &Arc::new(rec.clone()), ContentVersion::next());
        lib.set_aside(&ids);
        lib.flush();
        let mut again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        assert!(again.photos_placed_or_held().is_empty());
        assert_eq!(again.restore(&ids), ids);
        assert!(again.get(ids[0]).unwrap().edited);
        assert!(again.store().load(&rec.source().id).unwrap().is_some());
        again.flush();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_photo_never_takes_the_id_of_one_set_aside() {
        let dir = temp_dir("set-aside-ids");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let ids = lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        lib.set_aside(&ids);
        let more = lib.import(&[pair("b")], 0, OncePlaced::Nothing);
        assert_ne!(ids, more);
        lib.flush();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
