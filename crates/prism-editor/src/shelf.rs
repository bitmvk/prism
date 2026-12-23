use crate::State;
use crate::settings_writer::SettingsFile;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub(crate) const ALL_CATEGORIES: &str = "All";
const INDEX_FILE: &str = "index.json";
const UNREADABLE_INDEX_FILE: &str = "index.unreadable.json";

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(transparent)]
pub(crate) struct ShelfId(u64);

impl std::fmt::Display for ShelfId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Shelved<T> {
    id: ShelfId,
    pub(crate) name: String,
    pub(crate) category: Option<String>,
    pub(crate) content: T,
}

impl<T> Shelved<T> {
    pub(crate) fn id(&self) -> ShelfId {
        self.id
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Shelf<T> {
    next_id: ShelfId,
    items: Vec<Shelved<T>>,
}

impl<T> Default for Shelf<T> {
    fn default() -> Self {
        Self {
            next_id: ShelfId::default(),
            items: Vec::new(),
        }
    }
}

impl<T> Shelf<T> {
    pub(crate) fn items(&self) -> &[Shelved<T>] {
        &self.items
    }

    pub(crate) fn get(&self, id: ShelfId) -> Option<&Shelved<T>> {
        self.items.iter().find(|i| i.id == id)
    }

    pub(crate) fn get_mut(&mut self, id: ShelfId) -> Option<&mut Shelved<T>> {
        self.items.iter_mut().find(|i| i.id == id)
    }

    pub(crate) fn add(&mut self, name: String, category: Option<String>, content: T) -> ShelfId {
        let id = self.next_id;
        self.next_id = ShelfId(id.0 + 1);
        self.items.push(Shelved {
            id,
            name,
            category,
            content,
        });
        id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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

pub(crate) struct Listed<'a> {
    pub(crate) id: ShelfId,
    pub(crate) name: &'a str,
    pub(crate) category: Option<&'a str>,
}

pub(crate) trait AnyShelf {
    fn listed(&self) -> Vec<Listed<'_>>;
    fn rename(&mut self, id: ShelfId, name: String);
    fn move_to(&mut self, id: ShelfId, category: Option<String>);
    fn rename_category(&mut self, from: &str, to: String);
    fn remove(&mut self, id: ShelfId);
}

impl<T> AnyShelf for Shelf<T> {
    fn listed(&self) -> Vec<Listed<'_>> {
        self.items
            .iter()
            .map(|i| Listed {
                id: i.id,
                name: &i.name,
                category: i.category.as_deref(),
            })
            .collect()
    }

    fn rename(&mut self, id: ShelfId, name: String) {
        if let Some(item) = self.get_mut(id) {
            item.name = name;
        }
    }

    fn move_to(&mut self, id: ShelfId, category: Option<String>) {
        if let Some(item) = self.get_mut(id) {
            item.category = category;
        }
    }

    fn rename_category(&mut self, from: &str, to: String) {
        for item in &mut self.items {
            if item.category.as_deref() == Some(from) {
                item.category = Some(to.clone());
            }
        }
    }

    fn remove(&mut self, id: ShelfId) {
        self.items.retain(|i| i.id != id);
    }
}

impl dyn AnyShelf + '_ {
    pub(crate) fn categories(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .listed()
            .into_iter()
            .filter_map(|i| i.category.map(str::to_string))
            .collect();
        names.sort_by_key(|name| (name.to_lowercase(), name.clone()));
        names.dedup();
        names
    }

    pub(crate) fn category_spelled_like(&self, name: &str) -> Option<String> {
        self.categories()
            .into_iter()
            .find(|c| c.to_lowercase() == name.to_lowercase())
    }

    pub(crate) fn in_category(&self, category: Option<&str>) -> Vec<Listed<'_>> {
        self.listed()
            .into_iter()
            .filter(|i| i.category == category)
            .collect()
    }

    pub(crate) fn find(&self, id: ShelfId) -> Option<Listed<'_>> {
        self.listed().into_iter().find(|i| i.id == id)
    }
}

impl State {
    pub(crate) fn shelf(&self, kind: ShelfKind) -> &dyn AnyShelf {
        match kind {
            ShelfKind::Luts => &self.luts.shelf,
            ShelfKind::Presets => &self.presets.shelf,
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

pub(crate) enum ReadIndex<T> {
    Read(Shelf<T>),
    SetAsideUnreadable,
}

impl<T: DeserializeOwned> ReadIndex<T> {
    pub(crate) fn from_dir(dir: &Path) -> Self {
        let file = dir.join(INDEX_FILE);
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Self::Read(Shelf::default());
            }
            Err(e) => {
                eprintln!("prism: can't read {}: {e}", file.display());
                return Self::SetAsideUnreadable;
            }
        };
        match serde_json::from_slice(&bytes) {
            Ok(shelf) => Self::Read(shelf),
            Err(e) => {
                eprintln!("prism: can't read {}: {e}", file.display());
                let _ = std::fs::rename(&file, dir.join(UNREADABLE_INDEX_FILE));
                Self::SetAsideUnreadable
            }
        }
    }
}

pub(crate) fn write_index<T: Clone + Serialize + Send + Sync + 'static>(
    writer: &mut crate::settings_writer::SettingsWriter,
    file: SettingsFile,
    dir: PathBuf,
    shelf: &Shelf<T>,
) {
    let shelf = shelf.clone();
    writer.write(file, move || {
        let bytes = serde_json::to_vec_pretty(&shelf).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        crate::library::write_atomic(&dir.join(INDEX_FILE), &bytes).map_err(|e| e.to_string())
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

    #[test]
    fn categories_are_the_ones_its_items_are_in_so_an_emptied_one_goes() {
        let mut shelf = shelf(&[("a", Some("Film")), ("b", None), ("c", Some("bw"))]);
        let categories = |shelf: &Shelf<()>| (shelf as &dyn AnyShelf).categories();
        assert_eq!(categories(&shelf), ["bw", "Film"]);
        let a = shelf.items()[0].id();
        shelf.move_to(a, None);
        assert_eq!(categories(&shelf), ["bw"]);
    }

    #[test]
    fn renaming_a_category_moves_all_its_items() {
        let mut shelf = shelf(&[("a", Some("Film")), ("b", Some("Film")), ("c", Some("bw"))]);
        shelf.rename_category("Film", "Analog".into());
        let any: &dyn AnyShelf = &shelf;
        assert_eq!(any.in_category(Some("Analog")).len(), 2);
        assert_eq!(any.categories(), ["Analog", "bw"]);
    }

    #[test]
    fn an_id_is_never_given_twice() {
        let mut shelf = shelf(&[("a", None)]);
        let a = shelf.items()[0].id();
        shelf.remove(a);
        assert_ne!(shelf.add("b".into(), None, ()), a);
    }
}
