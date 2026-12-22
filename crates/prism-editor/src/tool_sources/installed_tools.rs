use prism_tools::installed::{Package, Store};
use std::path::PathBuf;

pub(crate) struct InstalledTools {
    store: Store,
    packages: Vec<Package>,
}

impl InstalledTools {
    pub(crate) fn read_from(dir: PathBuf) -> Self {
        let store = Store::new(dir);
        let packages = store.installed();
        Self { store, packages }
    }

    pub(crate) fn get(&self, namespace: &str, id: &str) -> Option<Package> {
        self.packages
            .iter()
            .find(|p| p.namespace == namespace && p.id == id)
            .cloned()
    }

    pub(crate) fn change<R>(&mut self, change: impl FnOnce(&Store) -> R) -> R {
        let done = change(&self.store);
        self.reread();
        done
    }

    pub(crate) fn store_for_a_worker(&self) -> Store {
        self.store.clone()
    }

    pub(crate) fn reread(&mut self) {
        self.packages = self.store.installed();
    }
}
