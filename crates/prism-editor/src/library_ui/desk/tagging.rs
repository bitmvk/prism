use super::undo::UndoStep;
use super::*;
use crate::library::{Tag, TagId, TagName, TagsBefore};

pub(super) const TAGS_OFFERED_AT_ONCE: usize = 8;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum TagFilter {
    #[default]
    Off,
    Untagged,
    Every(BTreeSet<TagId>),
}

impl TagFilter {
    pub(super) fn keeps(&self, p: &Photo) -> bool {
        match self {
            Self::Off => true,
            Self::Untagged => p.tags.is_empty(),
            Self::Every(tags) => tags.is_subset(&p.tags),
        }
    }

    pub(super) fn holds(&self, tag: TagId) -> bool {
        matches!(self, Self::Every(tags) if tags.contains(&tag))
    }

    fn of(tags: BTreeSet<TagId>) -> Self {
        match tags.is_empty() {
            true => Self::Off,
            false => Self::Every(tags),
        }
    }

    fn pressed(&self, tag: TagId, beside_the_others: bool) -> Self {
        let mut tags = match self {
            Self::Every(tags) => tags.clone(),
            Self::Off | Self::Untagged => BTreeSet::new(),
        };
        let was_on = tags.contains(&tag);
        if !beside_the_others {
            let was_alone = was_on && tags.len() == 1;
            tags = BTreeSet::new();
            if !was_alone {
                tags.insert(tag);
            }
        } else if was_on {
            tags.remove(&tag);
        } else {
            tags.insert(tag);
        }
        Self::of(tags)
    }

    pub(super) fn forget_deleted_tags(&mut self, lib: &Library) {
        if let Self::Every(tags) = self {
            tags.retain(|&t| lib.tags().get(t).is_some());
            *self = Self::of(std::mem::take(tags));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TagSpread {
    Absent,
    Partial(usize),
    Complete,
}

#[derive(PartialEq)]
pub(super) struct TagsOn {
    pub(super) photos: usize,
    tagged: HashMap<TagId, usize>,
}

impl TagsOn {
    pub(super) fn the(photos: &[PhotoId], lib: &Library) -> Self {
        let mut tagged = HashMap::new();
        for photo in photos.iter().filter_map(|&id| lib.get(id)) {
            for &tag in &photo.tags {
                *tagged.entry(tag).or_default() += 1;
            }
        }
        Self {
            photos: photos.len(),
            tagged,
        }
    }

    pub(super) fn spread(&self, tag: TagId) -> TagSpread {
        match self.tagged.get(&tag) {
            None => TagSpread::Absent,
            Some(&n) if n == self.photos => TagSpread::Complete,
            Some(&n) => TagSpread::Partial(n),
        }
    }
}

pub(super) fn targets(s: &State) -> Vec<PhotoId> {
    match s.lib.selection.is_empty() {
        true => s.lib.desk.focus.into_iter().collect(),
        false => s.lib.selection.ids().to_vec(),
    }
}

pub(super) fn tags_on_the_targets(s: &State) -> Versioned<TagsOn> {
    let (lib, desk) = (&s.lib, &s.lib.desk);
    let targets_now = (lib.selection.version(), desk.focus);
    desk.tags_on_the_targets
        .get((lib.library.revision(), targets_now), || {
            TagsOn::the(&targets(s), &lib.library)
        })
}

pub(super) fn photos_named(s: &State, photos: &[PhotoId]) -> String {
    match photos {
        [only] => s
            .lib
            .library
            .get(*only)
            .map_or_else(|| "a photo".into(), |p| p.name.clone()),
        many => format!("{} photos", many.len()),
    }
}

fn name_of(s: &State, tag: TagId) -> String {
    (s.lib.library.tags().get(tag)).map_or_else(String::new, |t| t.name.to_string())
}

fn keep_for_undo(s: &mut State, before: TagsBefore) {
    s.lib.desk.undo_steps.push(UndoStep::Tags(before));
    fade_out_the_tiles_that_left(s);
}

pub(super) fn close_the_picker_once_the_selection_moves_on(s: &mut State) -> bool {
    let selection = s.lib.selection.version();
    let moved_on = (s.lib.desk.tag_picker.as_ref()).is_some_and(|p| p.while_selected != selection);
    if moved_on {
        close_picker(s);
    }
    moved_on
}

pub(super) fn keep_the_picker_open_over_photos_that_left_the_view(lib: &mut LibraryUi) {
    if let Some(picker) = &mut lib.desk.tag_picker {
        picker.while_selected = lib.selection.version();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Toggled {
    Added,
    Removed,
}

fn toggle(s: &mut State, photos: &[PhotoId], tag: TagId) -> Toggled {
    let (toggled, before) = match TagsOn::the(photos, &s.lib.library).spread(tag) {
        TagSpread::Complete => (Toggled::Removed, s.lib.library.remove_tag(photos, tag)),
        TagSpread::Absent | TagSpread::Partial(_) => {
            (Toggled::Added, s.lib.library.add_tags(photos, &[tag]))
        }
    };
    keep_for_undo(s, before);
    toggled
}

pub(super) fn toggle_and_say_so(s: &mut State, photos: &[PhotoId], tag: TagId) {
    if photos.is_empty() || s.lib.library.tags().get(tag).is_none() {
        return;
    }
    let toggled = toggle(s, photos, tag);
    let (name, on) = (name_of(s, tag), photos_named(s, photos));
    let said = match toggled {
        Toggled::Added => {
            s.lib.desk.last_added_tags = vec![tag];
            format!("Tagged {on} “{name}” · Ctrl+Z undoes")
        }
        Toggled::Removed => format!("Removed “{name}” from {on} · Ctrl+Z undoes"),
    };
    s.toast_what_happened(said, ToastKind::Info);
}

pub(super) fn remove_from_the_targets(s: &mut State, tag: TagId) {
    let photos = targets(s);
    let before = s.lib.library.remove_tag(&photos, tag);
    keep_for_undo(s, before);
}

pub(super) fn repeat_the_last_tags(s: &mut State) {
    let photos = targets(s);
    if photos.is_empty() {
        return;
    }
    let tags: Vec<TagId> = (s.lib.desk.last_added_tags.iter().copied())
        .filter(|&t| s.lib.library.tags().get(t).is_some())
        .collect();
    if tags.is_empty() {
        s.toast_what_happened(
            "No tags to repeat yet: press T to add some",
            ToastKind::Info,
        );
        return;
    }
    let before = s.lib.library.add_tags(&photos, &tags);
    keep_for_undo(s, before);
    let names: Vec<String> = tags
        .iter()
        .map(|&t| format!("“{}”", name_of(s, t)))
        .collect();
    let on = photos_named(s, &photos);
    s.toast_what_happened(
        format!("Tagged {on} {} · Ctrl+Z undoes", names.join(", ")),
        ToastKind::Info,
    );
}

pub(super) fn press_tag_in_the_sidebar(s: &mut State, tag: TagId, mods: rune::Mods) {
    let beside_the_others = mods.ctrl || mods.cmd;
    show_tagged(s, s.lib.desk.tag_filter.pressed(tag, beside_the_others));
}

pub(super) fn press_untagged_in_the_sidebar(s: &mut State) {
    let filter = match s.lib.desk.tag_filter {
        TagFilter::Untagged => TagFilter::Off,
        TagFilter::Off | TagFilter::Every(_) => TagFilter::Untagged,
    };
    show_tagged(s, filter);
}

fn show_tagged(s: &mut State, filter: TagFilter) {
    s.lib.desk.tag_filter = filter;
    close_picker(s);
}

pub(crate) fn delete_the_tag_asked_about(s: &mut State) {
    let Some(LibraryConfirm::DeleteTag(tag)) = s.lib.confirm.take() else {
        return;
    };
    let name = name_of(s, tag);
    let before = s.lib.library.delete_tag(tag);
    let n = before.photos_changed();
    s.lib.desk.undo_steps.push(UndoStep::Tags(before));
    s.lib.desk.tag_filter.forget_deleted_tags(&s.lib.library);
    s.toast_what_happened(
        format!(
            "Deleted “{name}” from {n} photo{} · Ctrl+Z undoes",
            plural(n)
        ),
        ToastKind::Info,
    );
}

pub(crate) struct TagRename {
    tag: TagId,
}

impl TagRename {
    pub(super) fn merges_into<'a>(&self, typed: &TextEdit, lib: &'a Library) -> Option<&'a Tag> {
        lib.tags()
            .named(&TagName::typed(&typed.text)?)
            .filter(|t| t.id != self.tag)
    }
}

pub(super) fn start_renaming(s: &mut State, tag: TagId) {
    let mut text = TextEdit::new(name_of(s, tag));
    text.anchor = 0;
    text.focus = text.text.len();
    s.lib.desk.tag_rename = Some(TagRename { tag });
    s.lib.desk.tag_rename_text = text;
}

pub(super) fn finish_renaming(s: &mut State) {
    let Some(rename) = s.lib.desk.tag_rename.take() else {
        return;
    };
    let Some(name) = TagName::typed(&s.lib.desk.tag_rename_text.text) else {
        return;
    };
    let before = s
        .lib
        .library
        .rename_tag_or_merge_into_its_namesake(rename.tag, &name);
    s.lib.desk.undo_steps.push(UndoStep::Tags(before));
    s.lib.desk.tag_filter.forget_deleted_tags(&s.lib.library);
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum PickerRow {
    Existing(TagId),
    Create(TagName),
}

struct MovedTo {
    row: usize,
    while_typed: String,
}

pub(crate) struct TagPicker {
    pub(super) photos: Vec<PhotoId>,
    while_selected: SelectionVersion,
    offered_while_nothing_is_typed: Vec<TagId>,
    added: Vec<TagId>,
    moved_to: Option<MovedTo>,
}

impl TagPicker {
    pub(super) fn rows(&self, typed: &str, lib: &Library) -> Vec<PickerRow> {
        let Some(typed) = TagName::typed(typed) else {
            return self
                .offered_while_nothing_is_typed
                .iter()
                .filter(|&&t| lib.tags().get(t).is_some())
                .take(TAGS_OFFERED_AT_ONCE)
                .map(|&t| PickerRow::Existing(t))
                .collect();
        };
        let sought = typed.ignoring_case();
        let (starting, containing): (Vec<&Tag>, Vec<&Tag>) = lib
            .tags()
            .by_name()
            .into_iter()
            .filter(|t| t.name.ignoring_case().contains(&sought))
            .partition(|t| t.name.ignoring_case().starts_with(&sought));
        let creates = lib.tags().named(&typed).is_none();
        starting
            .into_iter()
            .chain(containing)
            .take(TAGS_OFFERED_AT_ONCE)
            .map(|t| PickerRow::Existing(t.id))
            .chain(creates.then_some(PickerRow::Create(typed)))
            .collect()
    }

    pub(super) fn highlighted(&self, typed: &str, rows: usize) -> Option<usize> {
        let moved = (self.moved_to.as_ref())
            .filter(|m| m.while_typed == typed)
            .map(|m| m.row);
        let best_match = TagName::typed(typed).map(|_| 0);
        moved.or(best_match).filter(|&row| row < rows)
    }

    fn move_highlight(&mut self, by: isize, typed: &str, rows: usize) {
        if rows == 0 {
            return;
        }
        let row = match self.highlighted(typed, rows) {
            Some(at) => (at as isize + by).rem_euclid(rows as isize) as usize,
            None if by < 0 => rows - 1,
            None => 0,
        };
        self.moved_to = Some(MovedTo {
            row,
            while_typed: typed.to_string(),
        });
    }
}

pub(super) fn open_picker(s: &mut State, tx: &mut Tx) {
    let photos = targets(s);
    if photos.is_empty() {
        s.toast_what_happened("Select photos to tag them", ToastKind::Info);
        return;
    }
    s.lib.desk.preview = false;
    s.lib.desk.tag_picker = Some(TagPicker {
        photos,
        while_selected: s.lib.selection.version(),
        offered_while_nothing_is_typed: (s.lib.library.tags().last_used_first().iter())
            .map(|t| t.id)
            .collect(),
        added: Vec::new(),
        moved_to: None,
    });
    s.lib.desk.tag_picker_text = TextEdit::default();
    tx.focus(keys::TAG_PICKER_FIELD, true);
}

pub(super) fn close_picker(s: &mut State) {
    s.lib.desk.tag_picker = None;
}

pub(super) fn choose_in_the_picker(s: &mut State, row: &PickerRow) {
    let Some(photos) = s.lib.desk.tag_picker.as_ref().map(|p| p.photos.clone()) else {
        return;
    };
    let (tag, toggled) = match row {
        PickerRow::Existing(tag) => (*tag, toggle(s, &photos, *tag)),
        PickerRow::Create(name) => {
            let (tag, before) = s.lib.library.add_tag_named(&photos, name);
            keep_for_undo(s, before);
            (tag, Toggled::Added)
        }
    };
    let desk = &mut s.lib.desk;
    let picker = desk.tag_picker.as_mut().expect("it was open above");
    desk.tag_picker_text.replace_text("");
    picker.added.retain(|&t| t != tag);
    if toggled == Toggled::Added {
        picker.added.push(tag);
    }
    if !picker.offered_while_nothing_is_typed.contains(&tag) {
        picker.offered_while_nothing_is_typed.insert(0, tag);
    }
    if !picker.added.is_empty() {
        desk.last_added_tags.clone_from(&picker.added);
    }
}

pub(super) fn picker_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(picker) = &mut s.lib.desk.tag_picker else {
        return false;
    };
    let typed = s.lib.desk.tag_picker_text.text.clone();
    let rows = picker.rows(&typed, &s.lib.library);
    match &ev.key {
        Key::Escape => close_picker(s),
        Key::Up => picker.move_highlight(-1, &typed, rows.len()),
        Key::Down => picker.move_highlight(1, &typed, rows.len()),
        Key::Enter if tx.key_repeat() => {}
        Key::Enter => match picker.highlighted(&typed, rows.len()) {
            Some(row) => choose_in_the_picker(s, &rows[row]),
            None => close_picker(s),
        },
        Key::Command(c) if c.eq_ignore_ascii_case(&'z') && typed.is_empty() => {
            if s.lib.desk.undo_steps.last_changed_tags() {
                undo::undo(s);
            }
        }
        _ => return false,
    }
    true
}

pub(crate) mod keys {
    use crate::library::TagId;

    pub(crate) const TAG_PICKER: &str = "desk-lib-tag-picker";
    pub(crate) const TAG_PICKER_FIELD: &str = "desk-lib-tag-picker-field";
    pub(crate) const TAG_RENAME_FIELD: &str = "desk-lib-tag-rename-field";
    pub(crate) const UNTAGGED: &str = "desk-lib-untagged";
    pub(crate) const SELECTION_TAG: &str = "desk-lib-sel-tag";
    pub(crate) const INFO_ADD_TAG: &str = "desk-lib-info-add-tag";

    pub(crate) fn sidebar_tag(tag: TagId) -> String {
        format!("desk-lib-tag-{tag}")
    }

    pub(crate) fn picker_row(row: usize) -> String {
        format!("desk-lib-tag-picker-row-{row}")
    }

    pub(crate) fn info_tag(tag: TagId) -> String {
        format!("desk-lib-info-tag-{tag}")
    }

    pub(crate) fn info_remove_tag(tag: TagId) -> String {
        format!("desk-lib-info-remove-tag-{tag}")
    }
}
