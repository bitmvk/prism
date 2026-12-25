mod complete_params;
mod decided_passes;
mod wgsl_constants;

use prism_core::edit::StackEntry;
use prism_core::engine::{KeyedEngine, RenderStats};
use prism_core::package::PackageError;
use prism_core::params::{ParamValue, Params};
use prism_core::registry::{DeviceLimits, Registry};
use prism_core::render::{Render, Working};
use prism_core::testing::{Photo, add_photo, in_the_working_space, rgb_source};
use prism_core::tool::ToolDef;
use prism_core::{Engine, InstanceId, Place, RenderRequest, RenderScale, Size};

const SIZE: Size = Size::new(96, 64);

fn package(id: &str, manifest: &str, files: &[(&str, &str)]) -> Result<ToolDef, PackageError> {
    let toml = prism_core::package::in_this_package_format(&format!(
        "id = \"{id}\"\nversion = 1\nname = \"{id}\"\nicon = \"icon.svg\"\n{manifest}"
    ));
    ToolDef::from_files(&|name| match name {
        "tool.toml" => Some(toml.clone().into_bytes()),
        "icon.svg" => Some(b"<svg/>".to_vec()),
        other => (files.iter())
            .find(|(file, _)| *file == other)
            .map(|(_, text)| text.as_bytes().to_vec()),
    })
}

fn source_px(x: u32, y: u32) -> [f32; 3] {
    [x as f32 / 128.0, y as f32 / 64.0, 0.25]
}

#[track_caller]
fn assert_same_pixels(rendered: &[[f32; 4]], expected: &[[f32; 4]], when: &str) {
    const ROUNDING: f32 = 1e-5;
    assert_eq!(rendered.len(), expected.len(), "{when}");
    for (i, (a, b)) in rendered.iter().zip(expected).enumerate() {
        let far = a.iter().zip(b).any(|(a, b)| (a - b).abs() > ROUNDING);
        assert!(!far, "{when}: texel {i} is {a:?}, not {b:?}");
    }
}

struct Editing {
    eng: Engine,
    photo: Photo,
    tools: Vec<InstanceId>,
}

impl Editing {
    fn with_each(name: &str, defs: &[ToolDef]) -> Self {
        Self::of_a_photo(name, SIZE, defs)
    }

    fn of_a_photo(name: &str, size: Size, defs: &[ToolDef]) -> Self {
        let mut registry = Registry::new(DeviceLimits::DESKTOP);
        for def in defs {
            registry.add_tool(def.clone()).expect("the tool registers");
        }
        let eng = KeyedEngine::new(
            prism_core::testing::gpu_whose_driver_never_swaps_a_running_shader(),
            registry,
        )
        .engine;
        let mut photo = add_photo(
            &eng,
            in_the_working_space(rgb_source(name, size, source_px)),
        );
        let instances: Vec<_> = defs.iter().map(|def| photo.rec.instance(def)).collect();
        let tools = instances.iter().map(|inst| inst.id()).collect();
        photo.rec.edit(eng.registry(), |rec| {
            for inst in instances {
                rec.push(Place::Stack, StackEntry::Tool(inst));
            }
        });
        Self { eng, photo, tools }
    }

    fn set(&mut self, tool: usize, key: &str, value: impl Into<ParamValue>) {
        self.photo.rec.edit(self.eng.registry(), |rec| {
            rec.find_mut(self.tools[tool])
                .unwrap()
                .params_checked_on_drop(self.eng.registry())
                .set(key, value)
        });
    }

    fn params(&self, tool: usize) -> Params {
        (self.photo.rec.find(self.tools[tool]))
            .expect("the tool is in the stack")
            .params()
            .clone()
    }

    fn disable(&mut self, tool: usize) {
        self.photo.rec.edit(self.eng.registry(), |rec| {
            rec.find_mut(self.tools[tool]).unwrap().set_enabled(false)
        });
    }

    fn rendered(&self, render: Render) -> (Vec<[f32; 4]>, RenderStats) {
        let (pixels, stats) = (self.eng)
            .render(&self.photo.rec, &render, Working)
            .expect("the photo renders");
        (pixels.data, stats)
    }

    fn exported(&self) -> (Vec<[f32; 4]>, RenderStats) {
        self.rendered(Render::export(RenderRequest::full(RenderScale::SOURCE)))
    }

    fn dragging(&self, tool: usize) -> (Vec<[f32; 4]>, RenderStats) {
        let view = RenderRequest::full(RenderScale::SOURCE);
        self.rendered(Render::live_preview(view, self.tools[tool], &|| false))
    }
}
