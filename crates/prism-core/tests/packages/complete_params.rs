use super::{Editing, package};
use prism_core::edit::{EditRecord, SavedRecord, StackEntry, UnixSeconds};
use prism_core::params::{ParamPath, ParamValue, Params};
use prism_core::tool::{Migrations, ToolDef};
use prism_core::{Instance, Place};
use std::sync::{Arc, Mutex};

const PARAMS: &str = r#"
[[params]]
key = "gain"
label = "Gain"
kind = { float = { default = 2.0, min = 0.0, max = 4.0, unit = "plain" } }

[[params]]
key = "crop"
label = "Crop"
[params.kind.struct]
[[params.kind.struct.fields]]
key = "lift"
label = "Lift"
kind = { float = { default = 0.25, min = 0.0, max = 1.0, unit = "plain" } }
[[params.kind.struct.fields]]
key = "orientation"
label = "Orientation"
kind = { enum = { default = "landscape", options = [{ key = "portrait", label = "Portrait" }, { key = "landscape", label = "Landscape" }] } }

[[params]]
key = "lines"
label = "Lines"
[params.kind.list]
max_len = 4
[params.kind.list.item.struct]
[[params.kind.list.item.struct.fields]]
key = "weight"
label = "Weight"
kind = { float = { default = 0.5, min = 0.0, max = 1.0, unit = "plain" } }
[[params.kind.list.item.struct.fields]]
key = "side"
label = "Side"
kind = { enum = { default = "left", options = [{ key = "left", label = "Left" }, { key = "right", label = "Right" }] } }
"#;

const SHADER: &str = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { \
     let turned = select(0.0, 0.125, p.crop.orientation == CROP_ORIENTATION_LANDSCAPE); \
     return vec4f(px.rgb * p.gain + p.crop.lift + turned + f32(p.lines.count), px.a); }";

fn tool(version: u32) -> ToolDef {
    let manifest = format!("[kind]\ntype = \"pixel\"\nwgsl = \"pixel.wgsl\"\n{PARAMS}");
    let mut def = package("test.complete", &manifest, &[("pixel.wgsl", SHADER)]).unwrap();
    def.version = version;
    def
}

fn field<'v>(value: &'v mut ParamValue, key: &str) -> Option<&'v mut ParamValue> {
    match value {
        ParamValue::Struct(fields) => fields.get_mut(key),
        other => panic!("{other:?} is no struct"),
    }
}

fn structure(fields: &[(&str, ParamValue)]) -> ParamValue {
    ParamValue::Struct(
        (fields.iter())
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    )
}

fn saved_by_an_older_app(params: &mut Params) {
    params.remove(&ParamPath::key("gain"));
    params.set(
        "crop",
        structure(&[("orientation", ParamValue::Enum("portrait".into()))]),
    );
    params.set(
        "lines",
        ParamValue::List(vec![
            structure(&[]),
            structure(&[("side", ParamValue::UnresolvedEnumIndex(1))]),
            structure(&[("side", ParamValue::UnresolvedEnumIndex(9))]),
        ]),
    );
    params.set("forgotten", 3.0f32);
}

fn assert_complete(inst: &Instance) {
    let line = |side: ParamValue| structure(&[("weight", ParamValue::Float(0.5)), ("side", side)]);
    let at = |key: &str| inst.params().at(&ParamPath::key(key)).cloned();
    assert_eq!(at("gain"), Some(ParamValue::Float(2.0)));
    assert_eq!(
        at("crop"),
        Some(structure(&[
            ("lift", ParamValue::Float(0.25)),
            ("orientation", ParamValue::Enum("portrait".into())),
        ]))
    );
    assert_eq!(
        at("lines"),
        Some(ParamValue::List(vec![
            line(ParamValue::Enum("left".into())),
            line(ParamValue::Enum("right".into())),
            line(ParamValue::UnresolvedEnumIndex(9)),
        ]))
    );
    assert_eq!(
        at("forgotten"),
        Some(ParamValue::Float(3.0)),
        "unknown keys stay"
    );
}

fn reopened(editing: &Editing, saved: &EditRecord) -> EditRecord {
    let json = serde_json::to_value(saved).unwrap();
    editing.eng.admit(SavedRecord::from_value(json)).unwrap()
}

impl Editing {
    fn as_an_older_app_saved_it(
        &self,
        version: u32,
        saved: impl FnOnce(&mut Params),
    ) -> EditRecord {
        let mut rec = self.photo.rec.clone();
        rec.edit_as_an_older_app_saved_it(|rec| {
            let inst = rec.find_mut(self.tools[0]).unwrap();
            *inst = inst.as_saved_at_version(version, saved);
        });
        rec
    }

    fn renders(&mut self, rec: EditRecord) -> Vec<[f32; 4]> {
        self.photo.rec = rec;
        self.exported().0
    }
}

#[test]
fn a_record_opens_with_every_declared_param_field_and_list_item_field() {
    let editing = Editing::with_each("complete-open", &[tool(1)]);
    let saved = editing.as_an_older_app_saved_it(1, saved_by_an_older_app);
    let opened = reopened(&editing, &saved);
    assert_complete(opened.find(editing.tools[0]).unwrap());
    assert_eq!(
        reopened(&editing, &opened),
        opened,
        "opening it again adds nothing"
    );
}

#[test]
fn a_pasted_instance_and_a_snapshot_are_complete_too() {
    let editing = Editing::with_each("complete-paste", &[tool(1)]);
    let mut saved = editing.as_an_older_app_saved_it(1, saved_by_an_older_app);
    let then =
        saved.edit_as_an_older_app_saved_it(|rec| rec.take_snapshot("then".into(), UnixSeconds(0)));
    let mut opened = reopened(&editing, &saved);
    assert!(
        (opened.snapshot(then).unwrap()).is_what_the_photo_shows(&opened),
        "the photo still shows the snapshot taken of it"
    );
    let StackEntry::Tool(in_the_snapshot) = &opened.snapshot(then).unwrap().stack()[0] else {
        panic!("the snapshot holds the tool")
    };
    assert_complete(in_the_snapshot);

    let incomplete = saved.find(editing.tools[0]).unwrap().clone();
    let blobs = saved.blobs().clone();
    opened.edit(editing.eng.registry(), |rec| {
        rec.set_stack(vec![]);
        rec.paste_stack(&[StackEntry::Tool(incomplete)], &blobs);
    });
    let StackEntry::Tool(pasted) = &opened.stack()[0] else {
        panic!("the paste holds the tool")
    };
    assert_complete(pasted);
}

#[test]
fn a_record_without_a_param_renders_as_one_that_saved_its_default() {
    let mut editing = Editing::with_each("complete-render", &[tool(1)]);
    let with_defaults = editing.exported().0;
    let without = editing.as_an_older_app_saved_it(1, |params| {
        params.remove(&ParamPath::key("gain"));
        params.remove(&ParamPath::key("crop"));
        params.remove(&ParamPath::key("lines"));
    });
    let opened = reopened(&editing, &without);
    assert_eq!(editing.renders(opened), with_defaults);
}

#[test]
fn a_saved_struct_keeps_the_fields_it_has_when_one_is_missing() {
    let mut editing = Editing::with_each("complete-struct", &[tool(1)]);
    let without_lift = editing.as_an_older_app_saved_it(1, |params| {
        params.set(
            "crop",
            structure(&[("orientation", ParamValue::Enum("portrait".into()))]),
        );
    });
    let spelled_out = editing.as_an_older_app_saved_it(1, |params| {
        *field(params.value_mut("crop").unwrap(), "orientation").unwrap() =
            ParamValue::Enum("portrait".into());
    });
    let opened = [without_lift, spelled_out].map(|saved| reopened(&editing, &saved));
    assert_eq!(opened[0], opened[1]);
    let [a, b] = opened.map(|rec| editing.renders(rec));
    assert_eq!(a, b);
}

#[test]
fn a_value_of_the_wrong_type_stays_as_saved() {
    let editing = Editing::with_each("complete-mistyped", &[tool(1)]);
    let saved = editing.as_an_older_app_saved_it(1, |params| {
        params.set("gain", true);
        params.set("crop", 1.0f32);
    });
    let opened = reopened(&editing, &saved);
    let params = opened.find(editing.tools[0]).unwrap().params();
    assert_eq!(
        params.at(&ParamPath::key("gain")),
        Some(&ParamValue::Bool(true))
    );
    assert_eq!(
        params.at(&ParamPath::key("crop")),
        Some(&ParamValue::Float(1.0))
    );
}

#[test]
fn a_migration_reads_the_record_as_it_was_saved_and_its_result_is_completed() {
    let seen: Arc<Mutex<Vec<Params>>> = Arc::default();
    let mut def = tool(2);
    let noted = seen.clone();
    def.callbacks.set_migrate(Migrations {
        steps_from: [1].into(),
        run: Arc::new(move |_, params| {
            noted.lock().unwrap().push(params.clone());
            Ok(params)
        }),
    });
    let editing = Editing::with_each("complete-migrated", &[def]);
    let saved = editing.as_an_older_app_saved_it(1, saved_by_an_older_app);
    let raw = saved.find(editing.tools[0]).unwrap().params().clone();
    let opened = reopened(&editing, &saved);
    let inst = opened.find(editing.tools[0]).unwrap();
    assert_eq!(inst.tool_version(), 2);
    assert_complete(inst);
    assert_eq!(*seen.lock().unwrap(), [raw]);
}

#[test]
fn an_edit_completes_an_instance_put_into_the_stack() {
    let mut editing = Editing::with_each("complete-push", &[tool(1)]);
    let incomplete = editing.as_an_older_app_saved_it(1, saved_by_an_older_app);
    let inst = incomplete.find(editing.tools[0]).unwrap().clone();
    let registry = editing.eng.registry();
    editing.photo.rec.edit(registry, |rec| {
        rec.set_stack(vec![]);
        rec.push(Place::Stack, StackEntry::Tool(inst));
    });
    assert_complete(editing.photo.rec.find(editing.tools[0]).unwrap());
}
