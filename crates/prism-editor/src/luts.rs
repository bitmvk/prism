use crate::blob_files::BlobFileKind;
use crate::jobs::{AppWake, Background};
use crate::kept_file::{files_in, files_oldest_first};
use crate::needs::Needs;
use crate::params::choose_with_blobs;
use crate::session::SessionId;
use crate::settings_ui::SubPage;
use crate::settings_writer::SettingsFile;
use crate::shelf::{ContentDir, ContentFiles, FoundAgain, Shelf, ShelfId, ShelfKind, write_index};
use crate::{State, ToastKind};
use prism_core::edit::InstanceId;
use prism_core::lut::{Lut3d, LutDomain, LutSpace, parse_cube};
use prism_core::params::{BlobRef, ParamKind, ParamPath, ParamValue};
use prism_core::tool::{Blob, ToolDef};
use rune::{FileDialogOptions, FileHandle, Tx};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

pub(crate) mod built_in;

pub(crate) const LUT_TOOL: &str = "bitmvk.lut";
const LUTS_DIR: &str = "luts";
const CUBE_EXTENSION: &str = ".cube";
const LARGEST_CUBE_FILE_BYTES: u64 = 640 << 20;
pub(crate) const LUT_FILE: BlobFileKind = BlobFileKind {
    extension: "lut",
    called: "LUT",
};
const LUT_WITHOUT_A_NAME: &str = "LUT";
const SAMPLES_FILES: ContentFiles<StoredLut> = ContentFiles {
    kind: ShelfKind::Luts,
    one_without_a_name: LUT_WITHOUT_A_NAME,
    lost_with_the_index: "names, categories and color spaces",
    list_again: luts_of_the_samples_in,
    delete_those_off_the_shelf: delete_the_samples_no_lut_uses,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StoredLut {
    samples: BlobRef,
    domain: LutDomain,
    pub(crate) points: u32,
    pub(crate) input: LutSpace,
    pub(crate) output: OutputSpace,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OutputSpace {
    #[default]
    SameAsInput,
    Space(LutSpace),
}

impl OutputSpace {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::SameAsInput => "Same as input",
            Self::Space(space) => space.label(),
        }
    }

    fn after(self, input: LutSpace) -> LutSpace {
        match self {
            Self::SameAsInput => input,
            Self::Space(space) => space,
        }
    }
}

impl StoredLut {
    pub(crate) fn as_a_photo_holds_it(&self) -> Lut3d {
        Lut3d {
            samples: self.samples.clone(),
            domain: self.domain,
            input: self.input,
            output: self.output.after(self.input),
        }
    }

    fn has_the_colors_of(&self, lut: &Lut3d) -> bool {
        self.samples == lut.samples && self.domain == lut.domain
    }

    pub(crate) fn spaces(&self) -> String {
        format!(
            "{} → {}",
            self.input.label(),
            self.output.after(self.input).label()
        )
    }
}

struct ReadCube {
    name: String,
    samples: BlobRef,
    domain: LutDomain,
    points: u32,
}

struct ReadCubes {
    read: Vec<ReadCube>,
    refused: Vec<String>,
}

pub(crate) struct Adding {
    cubes: Vec<ReadCube>,
    pub(crate) refused: Vec<String>,
    pub(crate) category: Option<String>,
    pub(crate) input: LutSpace,
    pub(crate) output: OutputSpace,
}

impl Adding {
    pub(crate) fn count(&self) -> usize {
        self.cubes.len()
    }
}

struct Picked {
    session: SessionId,
    instance: InstanceId,
    path: ParamPath,
    lut: Lut3d,
    samples: Result<Blob, String>,
}

pub(crate) struct Luts {
    dir: ContentDir,
    pub(crate) shelf: Shelf<StoredLut>,
    imports: Background<ReadCubes>,
    pub(crate) adding: Option<Adding>,
    picked: Background<Picked>,
    pub(crate) warning: Option<String>,
}

impl Luts {
    pub(crate) fn new(app_dir: Option<&Path>, wake: &AppWake) -> Self {
        let opened = SAMPLES_FILES.open_shelf(app_dir.map(|d| d.join(LUTS_DIR)));
        Self {
            dir: opened.dir,
            shelf: opened.shelf.with_built_in(built_in::on_the_shelf()),
            warning: opened.warning,
            imports: wake.background(),
            adding: None,
            picked: wake.background(),
        }
    }

    pub(crate) fn dir(&self) -> Option<&Path> {
        self.dir.to_read()
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.imports.in_flight() || self.picked.in_flight()
    }

    pub(crate) fn importing(&self) -> bool {
        self.imports.in_flight()
    }

    pub(crate) fn on_the_shelf(&self, lut: &Lut3d) -> Option<ShelfId> {
        let mut items = self.shelf.items();
        items
            .find(|i| i.content.as_a_photo_holds_it() == *lut)
            .or_else(|| (self.shelf.items()).find(|i| i.content.has_the_colors_of(lut)))
            .map(|i| i.id)
    }
}

pub(crate) fn samples(dir: Option<&Path>, samples: &BlobRef) -> Result<Blob, String> {
    match (built_in::samples_of(samples), dir) {
        (Some(built_in), _) => Ok(built_in),
        (None, Some(dir)) => LUT_FILE.read(dir, samples),
        (None, None) => Err("there is no app storage to read it from".into()),
    }
}

fn delete_the_samples_no_lut_uses(dir: &Path, shelf: &Shelf<StoredLut>) {
    let used: HashSet<&BlobRef> = (shelf.added().iter()).map(|i| &i.content.samples).collect();
    for file in files_in(dir).unwrap_or_default() {
        if LUT_FILE
            .name_of(&file)
            .is_some_and(|samples| !used.contains(&samples))
        {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn luts_of_the_samples_in(dir: &Path) -> std::io::Result<FoundAgain<StoredLut>> {
    let mut found = FoundAgain::default();
    for samples in files_oldest_first(dir)?
        .iter()
        .filter_map(|f| LUT_FILE.name_of(f))
    {
        match LUT_FILE.width_of(dir, &samples) {
            Ok(Some(points)) => found.contents.push(StoredLut {
                samples,
                domain: LutDomain::default(),
                points,
                input: LutSpace::Srgb,
                output: OutputSpace::SameAsInput,
            }),
            Ok(None) => {}
            Err(e) => found.not_read = Some(format!("{}.{}: {e}", samples.0, LUT_FILE.extension)),
        }
    }
    Ok(found)
}

pub(crate) fn save_index(s: &mut State) {
    if let Some(dir) = s.luts.dir.to_write() {
        write_index(
            &mut s.app_data.writer,
            SettingsFile::Luts,
            dir.to_path_buf(),
            &s.luts.shelf,
        );
    }
}

pub(crate) fn pick_files(_: &mut State, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Add LUTs".into(),
        ..Default::default()
    }
    .filter("LUTs (.cube)", &["cube"]);
    tx.pick_files(options, |s: &mut State, picked, _: &mut Tx| match picked {
        Ok(Some(files)) if !files.is_empty() => import(s, files),
        Ok(_) => {}
        Err(e) => s.toast_what_happened(format!("Picker failed: {e}"), ToastKind::Error),
    });
}

pub(crate) fn import(s: &mut State, files: Vec<FileHandle>) {
    let Some(dir) = s.luts.dir.to_write().map(Path::to_path_buf) else {
        s.toast_what_happened("No app storage to keep LUTs in", ToastKind::Error);
        return;
    };
    save_index(s);
    s.luts.imports.request(move || {
        let mut cubes = ReadCubes {
            read: Vec::new(),
            refused: Vec::new(),
        };
        for file in files {
            match read_and_store(&dir, &file) {
                Ok(cube) => cubes.read.push(cube),
                Err(why) => cubes.refused.push(format!("{}: {why}", file.name())),
            }
        }
        cubes
    });
}

fn read_and_store(dir: &Path, file: &FileHandle) -> Result<ReadCube, String> {
    let mut bytes = Vec::new();
    file.reader()
        .and_then(|r| r.take(LARGEST_CUBE_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("it can't be read ({e})"))?;
    if bytes.len() as u64 > LARGEST_CUBE_FILE_BYTES {
        return Err("it is too large for a LUT".into());
    }
    let cube = parse_cube(&String::from_utf8_lossy(&bytes)).map_err(|e| e.to_string())?;
    let samples = cube.samples.content_ref();
    LUT_FILE
        .write(dir, &samples, &cube.samples)
        .map_err(|e| format!("it can't be saved ({e})"))?;
    Ok(ReadCube {
        name: name_of(file.name()),
        points: cube.samples.width,
        samples,
        domain: cube.domain,
    })
}

fn name_of(file: &str) -> String {
    let base = file.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    let stem = match base.len().checked_sub(CUBE_EXTENSION.len()) {
        Some(at)
            if base.is_char_boundary(at) && base[at..].eq_ignore_ascii_case(CUBE_EXTENSION) =>
        {
            base[..at].trim_end()
        }
        _ => base,
    };
    match stem.is_empty() {
        true => LUT_WITHOUT_A_NAME.to_string(),
        false => stem.to_string(),
    }
}

pub(crate) fn add_to_the_shelf(s: &mut State) {
    let Some(adding) = s.luts.adding.take() else {
        return;
    };
    let count = adding.count();
    for cube in adding.cubes {
        let lut = StoredLut {
            samples: cube.samples,
            domain: cube.domain,
            points: cube.points,
            input: adding.input,
            output: adding.output,
        };
        s.luts.shelf.add(cube.name, adding.category.clone(), lut);
    }
    save_index(s);
    let added = match count {
        1 => "LUT added".to_string(),
        n => format!("{n} LUTs added"),
    };
    s.toast_what_happened(added, ToastKind::Info);
}

pub(crate) fn change(s: &mut State, id: ShelfId, change: impl FnOnce(&mut StoredLut)) {
    if let Some(lut) = s.luts.shelf.added_mut(id) {
        change(&mut lut.content);
        save_index(s);
    }
}

pub(crate) fn lut_param(def: &ToolDef) -> Option<ParamPath> {
    def.params
        .iter()
        .find(|p| !p.hidden && matches!(p.kind, ParamKind::Lut3d))
        .map(|p| ParamPath::key(&p.key))
}

pub(crate) fn chosen(s: &State, instance: InstanceId, path: &ParamPath) -> Option<Lut3d> {
    match s.find_instance(instance)?.params().at(path)? {
        ParamValue::Lut3d(lut) => lut.clone(),
        _ => None,
    }
}

pub(crate) fn pick(s: &mut State, instance: InstanceId, path: ParamPath, id: ShelfId) {
    let Some(lut) = s.luts.shelf.get(id) else {
        return;
    };
    let dir = s.luts.dir().map(Path::to_path_buf);
    let lut = lut.content.as_a_photo_holds_it();
    if chosen(s, instance, &path).as_ref() == Some(&lut) {
        s.luts.picked.cancel();
        return;
    }
    let session = s.session.id();
    s.luts.picked.request(move || Picked {
        samples: samples(dir.as_deref(), &lut.samples),
        session,
        instance,
        path,
        lut,
    });
}

pub(crate) fn pick_none(s: &mut State, instance: InstanceId, path: ParamPath) {
    s.luts.picked.cancel();
    if chosen(s, instance, &path).is_some() {
        let none = vec![(path, ParamValue::Lut3d(None))];
        crate::params::choose(s, instance, none, crate::Progress::Completed);
    }
}

pub(crate) fn poll(s: &mut State) -> Needs {
    let mut changed = false;
    if let Some(cubes) = s.luts.imports.take() {
        changed = true;
        ask_about(s, cubes);
    }
    if let Some(picked) = s.luts.picked.take() {
        changed = true;
        put_in_the_photo(s, picked);
    }
    Needs::rebuild_if(changed)
}

fn ask_about(s: &mut State, cubes: ReadCubes) {
    if cubes.read.is_empty() {
        for why in cubes.refused {
            s.toast_what_happened(why, ToastKind::Error);
        }
        return;
    }
    s.luts.adding = Some(Adding {
        cubes: cubes.read,
        refused: cubes.refused,
        category: None,
        input: LutSpace::Srgb,
        output: OutputSpace::SameAsInput,
    });
    if !crate::settings_ui::is_open(s) {
        crate::settings_ui::open_at(s, ShelfKind::Luts.settings_page());
    }
    crate::settings_ui::open_dialog(s, crate::luts_ui::add_choices);
}

fn put_in_the_photo(s: &mut State, picked: Picked) {
    if picked.session != s.session.id() || s.find_instance(picked.instance).is_none() {
        return;
    }
    match picked.samples {
        Ok(samples) => choose_with_blobs(
            s,
            picked.instance,
            vec![(picked.path, ParamValue::Lut3d(Some(picked.lut)))],
            vec![samples],
            crate::Progress::Completed,
        ),
        Err(why) => s.toast_what_happened(format!("Can't use this LUT: {why}"), ToastKind::Error),
    }
}

fn cubes_in(s: &State, folder: &Path) -> Vec<ReadCube> {
    let dir = s.luts.dir.to_write().expect("a scene has app storage");
    let files = std::fs::read_dir(folder).expect("a folder of .cube files");
    let mut paths: Vec<PathBuf> = files.flatten().map(|f| f.path()).collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| read_and_store(dir, &FileHandle::from_path(path)).expect("a .cube file"))
        .collect()
}

pub(crate) fn scene(s: &mut State, folder: &Path) {
    const CATEGORIES: [Option<&str>; 3] = [Some("Film"), None, Some("Night")];
    for (cube, category) in cubes_in(s, folder)
        .into_iter()
        .zip(CATEGORIES.into_iter().cycle())
    {
        s.luts.adding = Some(Adding {
            cubes: vec![cube],
            refused: Vec::new(),
            category: category.map(str::to_string),
            input: LutSpace::Srgb,
            output: OutputSpace::SameAsInput,
        });
        add_to_the_shelf(s);
    }
}

pub(crate) fn scene_of_an_import(s: &mut State, folder: &Path) {
    let read = cubes_in(s, folder);
    ask_about(
        s,
        ReadCubes {
            read,
            refused: Vec::new(),
        },
    );
}

pub(crate) fn scene_of_a_lut_page(s: &mut State) {
    let first = s
        .luts
        .shelf
        .added()
        .first()
        .expect("a scene with LUTs")
        .id();
    crate::settings_ui::open_at(s, ShelfKind::Luts.settings_page());
    s.lib
        .settings
        .open_sub_page(SubPage::Shelved(ShelfKind::Luts, first));
}

#[cfg(test)]
mod tests;
