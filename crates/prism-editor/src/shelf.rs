use crate::State;
use crate::kept_file::KeptFile;
use crate::settings_writer::SettingsFile;
use prism_core::files::{Durability, write_atomic};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub(crate) const ALL_CATEGORIES: &str = "All";
const INDEX_FILE: &str = "index.json";

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(transparent)]
pub(crate) struct AddedId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ShelfId {
    Added(AddedId),
    BuiltIn(&'static str),
}

impl ShelfId {
    pub(crate) fn is_built_in(self) -> bool {
        matches!(self, Self::BuiltIn(_))
    }
}

impl std::fmt::Display for ShelfId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Added(AddedId(number)) => number.fmt(f),
            Self::BuiltIn(key) => write!(f, "built-in-{key}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Added<T> {
    id: AddedId,
    pub(crate) name: String,
    pub(crate) category: Option<String>,
    pub(crate) content: T,
}

impl<T> Added<T> {
    pub(crate) fn id(&self) -> ShelfId {
        ShelfId::Added(self.id)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BuiltIn<T> {
    pub(crate) key: &'static str,
    pub(crate) name: &'static str,
    pub(crate) category: &'static str,
    pub(crate) content: T,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OnTheShelf<'a, T> {
    pub(crate) id: ShelfId,
    pub(crate) name: &'a str,
    pub(crate) category: Option<&'a str>,
    pub(crate) content: &'a T,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Shelf<T> {
    next_id: AddedId,
    #[serde(rename = "items")]
    added: Vec<Added<T>>,
    #[serde(skip, default = "Vec::new")]
    built_in: Vec<BuiltIn<T>>,
}

impl<T> Default for Shelf<T> {
    fn default() -> Self {
        Self {
            next_id: AddedId::default(),
            added: Vec::new(),
            built_in: Vec::new(),
        }
    }
}

impl<T> Shelf<T> {
    pub(crate) fn with_built_in(self, built_in: Vec<BuiltIn<T>>) -> Self {
        Self { built_in, ..self }
    }

    pub(crate) fn added(&self) -> &[Added<T>] {
        &self.added
    }

    pub(crate) fn items(&self) -> impl Iterator<Item = OnTheShelf<'_, T>> {
        let added = self.added.iter().map(|i| OnTheShelf {
            id: i.id(),
            name: &i.name,
            category: i.category.as_deref(),
            content: &i.content,
        });
        let built_in = self.built_in.iter().map(|i| OnTheShelf {
            id: ShelfId::BuiltIn(i.key),
            name: i.name,
            category: Some(i.category),
            content: &i.content,
        });
        added.chain(built_in)
    }

    pub(crate) fn get(&self, id: ShelfId) -> Option<OnTheShelf<'_, T>> {
        self.items().find(|i| i.id == id)
    }

    pub(crate) fn added_mut(&mut self, id: ShelfId) -> Option<&mut Added<T>> {
        self.added.iter_mut().find(|i| i.id() == id)
    }

    pub(crate) fn add(&mut self, name: String, category: Option<String>, content: T) -> ShelfId {
        let id = self.next_id;
        self.next_id = AddedId(id.0 + 1);
        self.added.push(Added {
            id,
            name,
            category,
            content,
        });
        ShelfId::Added(id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ShelfKind {
    Luts,
    Presets,
}

impl ShelfKind {
    pub(crate) const ALL: [ShelfKind; 2] = [Self::Luts, Self::Presets];

    pub(crate) fn settings_page(self) -> &'static str {
        match self {
            Self::Luts => crate::luts_ui::SETTINGS_PAGE,
            Self::Presets => crate::presets_ui::SETTINGS_PAGE,
        }
    }

    pub(crate) fn one(self) -> &'static str {
        match self {
            Self::Luts => "LUT",
            Self::Presets => "preset",
        }
    }

    pub(crate) fn several(self) -> &'static str {
        match self {
            Self::Luts => "LUTs",
            Self::Presets => "presets",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Listed<'a> {
    pub(crate) id: ShelfId,
    pub(crate) name: &'a str,
    pub(crate) category: Option<&'a str>,
}

pub(crate) struct Listing<'a>(Vec<Listed<'a>>);

impl<'a> Listing<'a> {
    pub(crate) fn all(&self) -> &[Listed<'a>] {
        &self.0
    }

    pub(crate) fn added(self) -> Self {
        Self(self.0.into_iter().filter(|i| !i.id.is_built_in()).collect())
    }

    pub(crate) fn built_in(self) -> Self {
        Self(self.0.into_iter().filter(|i| i.id.is_built_in()).collect())
    }

    pub(crate) fn categories(&self) -> Vec<String> {
        let named = self.0.iter().filter_map(|i| i.category.map(str::to_string));
        let mut names: Vec<String> = named.collect();
        names.sort_by_key(|name| (name.to_lowercase(), name.clone()));
        names.dedup();
        names
    }

    pub(crate) fn category_spelled_like(&self, name: &str) -> Option<String> {
        self.categories()
            .into_iter()
            .find(|c| c.to_lowercase() == name.to_lowercase())
    }

    pub(crate) fn in_category(&self, category: Option<&str>) -> Vec<Listed<'a>> {
        let items = self.0.iter().filter(|i| i.category == category);
        items.copied().collect()
    }

    pub(crate) fn find(&self, id: ShelfId) -> Option<Listed<'a>> {
        self.0.iter().find(|i| i.id == id).copied()
    }
}

pub(crate) trait AnyShelf {
    fn listed(&self) -> Listing<'_>;
    fn rename(&mut self, id: ShelfId, name: String);
    fn move_to(&mut self, id: ShelfId, category: Option<String>);
    fn rename_category(&mut self, from: &str, to: String);
    fn remove(&mut self, id: ShelfId);
}

impl<T> AnyShelf for Shelf<T> {
    fn listed(&self) -> Listing<'_> {
        let items = self.items().map(|i| Listed {
            id: i.id,
            name: i.name,
            category: i.category,
        });
        Listing(items.collect())
    }

    fn rename(&mut self, id: ShelfId, name: String) {
        if let Some(item) = self.added_mut(id) {
            item.name = name;
        }
    }

    fn move_to(&mut self, id: ShelfId, category: Option<String>) {
        if let Some(item) = self.added_mut(id) {
            item.category = category;
        }
    }

    fn rename_category(&mut self, from: &str, to: String) {
        for item in &mut self.added {
            if item.category.as_deref() == Some(from) {
                item.category = Some(to.clone());
            }
        }
    }

    fn remove(&mut self, id: ShelfId) {
        self.added.retain(|i| i.id() != id);
    }
}

impl State {
    pub(crate) fn shelf(&self, kind: ShelfKind) -> &dyn AnyShelf {
        match kind {
            ShelfKind::Luts => &self.luts.shelf,
            ShelfKind::Presets => &self.presets.shelf,
        }
    }

    pub(crate) fn offered_on_the_shelf(&self, kind: ShelfKind) -> Listing<'_> {
        let listed = self.shelf(kind).listed();
        match self.settings.built_in_hidden.contains(&kind) {
            true => listed.added(),
            false => listed,
        }
    }

    pub(crate) fn change_shelf(&mut self, kind: ShelfKind, change: impl FnOnce(&mut dyn AnyShelf)) {
        match kind {
            ShelfKind::Luts => {
                change(&mut self.luts.shelf);
                crate::luts::save_index(self);
            }
            ShelfKind::Presets => {
                change(&mut self.presets.shelf);
                crate::presets::save_index(self);
            }
        }
    }
}

pub(crate) struct ContentFiles<T> {
    pub(crate) kind: ShelfKind,
    pub(crate) one_without_a_name: &'static str,
    pub(crate) lost_with_the_index: &'static str,
    pub(crate) list_again: fn(&Path) -> std::io::Result<Vec<T>>,
    pub(crate) delete_those_off_the_shelf: fn(&Path, &Shelf<T>),
}

pub(crate) struct OpenedShelf<T> {
    pub(crate) dir: Option<PathBuf>,
    pub(crate) shelf: Shelf<T>,
    pub(crate) warning: Option<String>,
}

impl<T: Serialize + DeserializeOwned> ContentFiles<T> {
    pub(crate) fn open_shelf(&self, dir: Option<PathBuf>) -> OpenedShelf<T> {
        let empty = |dir, warning| OpenedShelf {
            dir,
            shelf: Shelf::default(),
            warning,
        };
        let Some(dir) = dir else {
            return empty(None, None);
        };
        let list = format!("{} list", self.kind.one());
        let unread = match KeptFile::read(&dir.join(INDEX_FILE)) {
            KeptFile::Read(shelf) => {
                (self.delete_those_off_the_shelf)(&dir, &shelf);
                return OpenedShelf {
                    dir: Some(dir),
                    shelf,
                    warning: None,
                };
            }
            KeptFile::Missing => None,
            KeptFile::Unread(unread) if unread.a_new_one_may_take_its_place() => {
                Some(unread.warning(&list))
            }
            KeptFile::Unread(unread) => return empty(None, Some(unread.warning(&list))),
        };
        match self.shelf_of_the_files_in(&dir) {
            Ok(shelf) if shelf.added.is_empty() => empty(Some(dir), unread),
            Ok(shelf) => {
                let started = unread.unwrap_or_else(|| {
                    format!("Your {list} was missing, so a new one was started")
                });
                OpenedShelf {
                    dir: Some(dir),
                    shelf,
                    warning: Some(format!(
                        "{started}. Your {} are in it, without their {}",
                        self.kind.several(),
                        self.lost_with_the_index
                    )),
                }
            }
            Err(why) => empty(
                None,
                Some(format!(
                    "Your {} couldn't be listed again, so nothing new is kept: {why}",
                    self.kind.several()
                )),
            ),
        }
    }

    fn shelf_of_the_files_in(&self, dir: &Path) -> std::io::Result<Shelf<T>> {
        let mut shelf = Shelf::default();
        for (number, content) in (1..).zip((self.list_again)(dir)?) {
            shelf.add(
                format!("{} {number}", self.one_without_a_name),
                None,
                content,
            );
        }
        if !shelf.added.is_empty() {
            write_index_now(dir, &shelf)?;
        }
        Ok(shelf)
    }
}

fn write_index_now<T: Serialize>(dir: &Path, shelf: &Shelf<T>) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(shelf)?;
    write_atomic(&dir.join(INDEX_FILE), &bytes, Durability::SyncedToDisk)
}

pub(crate) fn write_index<T: Clone + Serialize + Send + Sync + 'static>(
    writer: &mut crate::settings_writer::SettingsWriter,
    file: SettingsFile,
    dir: PathBuf,
    shelf: &Shelf<T>,
) {
    let shelf = shelf.clone();
    writer.write(file, move || {
        write_index_now(&dir, &shelf).map_err(|e| e.to_string())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shelf(items: &[(&str, Option<&str>)]) -> Shelf<()> {
        let mut shelf = Shelf::default();
        for (name, category) in items {
            shelf.add(name.to_string(), category.map(str::to_string), ());
        }
        shelf
    }

    fn film_look() -> BuiltIn<()> {
        BuiltIn {
            key: "look",
            name: "Look",
            category: "Film",
            content: (),
        }
    }

    #[test]
    fn categories_are_the_ones_its_items_are_in_so_an_emptied_one_goes() {
        let mut shelf = shelf(&[("a", Some("Film")), ("b", None), ("c", Some("bw"))]);
        assert_eq!(shelf.listed().categories(), ["bw", "Film"]);
        let a = shelf.added()[0].id();
        shelf.move_to(a, None);
        assert_eq!(shelf.listed().categories(), ["bw"]);
    }

    #[test]
    fn renaming_a_category_moves_all_the_items_added_to_it_and_no_built_in_one() {
        let mut shelf = shelf(&[("a", Some("Film")), ("b", Some("Film")), ("c", Some("bw"))])
            .with_built_in(vec![film_look()]);
        shelf.rename_category("Film", "Analog".into());
        let listed = shelf.listed();
        assert_eq!(listed.in_category(Some("Analog")).len(), 2);
        assert_eq!(listed.categories(), ["Analog", "bw", "Film"]);
    }

    #[test]
    fn a_built_in_item_can_not_be_renamed_moved_removed_or_saved() {
        let mut shelf = shelf(&[("a", None)]).with_built_in(vec![film_look()]);
        let look = ShelfId::BuiltIn("look");
        shelf.rename(look, "Mine".into());
        shelf.move_to(look, None);
        shelf.remove(look);
        let kept = shelf.get(look).expect("it stays");
        assert_eq!((kept.name, kept.category), ("Look", Some("Film")));
        let saved = serde_json::to_string(&shelf).unwrap();
        let read: Shelf<()> = serde_json::from_str(&saved).unwrap();
        assert_eq!(read.items().count(), 1, "{saved}");
    }

    #[test]
    fn an_id_is_never_given_twice() {
        let mut shelf = shelf(&[("a", None)]);
        let a = shelf.added()[0].id();
        shelf.remove(a);
        assert_ne!(shelf.add("b".into(), None, ()), a);
    }
}
