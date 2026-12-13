use super::block::{GpuBlock, UniformArray, WgslEnum, gpu_block, wgsl_consts};
use super::{ATLAS_WIDTH, core_param_structs, struct_decl};
use crate::edit::Blend;
use crate::geom::Mat3;
use crate::io::Cfa;
use std::sync::OnceLock;

pub(crate) const CORE_GROUP: u32 = 0;
pub(crate) const PARAMS_GROUP: u32 = 1;
pub(crate) const OUTPUT_GROUP: u32 = 2;

pub(crate) const PROBE_DATA_WIDTH: usize = 4096;

const CFA_COLORS_PER_VEC4: usize = 4;
pub(crate) const CFA_VEC4S: usize = (Cfa::MAX * Cfa::MAX) as usize / CFA_COLORS_PER_VEC4;

gpu_block! {
    pub(crate) struct CoreGlobals as "CoreGlobals" {
        to_xyz: Mat3,
        from_xyz: Mat3,
        to_oklab_lms: Mat3,
        from_oklab_lms: Mat3,
        to_srgb_linear: Mat3,
        from_srgb_linear: Mat3,
        frame: [f32; 2],
        scale: f32,
        long_edge: f32,
        origin: [i32; 2],
        input_origin: [i32; 2],
        render_size: [u32; 2],
        region_size: [u32; 2],
        cfa_size: [u32; 2],
        source_scale: f32,
        probe_len: u32,
        cfa: UniformArray<[u32; 4], CFA_VEC4S>,
        probe: [f32; 4],
        lens_focal: f32,
        as_shot: [f32; 2],
    }
}

const XYZ_TO_OKLAB_LMS: Mat3 = Mat3([
    [0.8189330101, 0.3618667424, -0.1288597137],
    [0.0329845436, 0.9293118715, 0.0361456387],
    [0.0482003018, 0.2643662691, 0.6338517070],
]);
const OKLAB_LMS_TO_XYZ: Mat3 = Mat3([
    [1.2270138511, -0.5577999807, 0.2812561490],
    [-0.0405801784, 1.1122568696, -0.0716766787],
    [-0.0763812845, -0.4214819784, 1.5861632204],
]);
const XYZ_TO_SRGB_LINEAR: Mat3 = Mat3([
    [3.2404542, -1.5371385, -0.4985314],
    [-0.9692660, 1.8760108, 0.0415560],
    [0.0556434, -0.2040259, 1.0572252],
]);
const SRGB_LINEAR_TO_XYZ: Mat3 = Mat3([
    [0.4124564, 0.3575761, 0.1804375],
    [0.2126729, 0.7151522, 0.0721750],
    [0.0193339, 0.1191920, 0.9503041],
]);

pub(crate) struct WorkingMatrices {
    pub(crate) to_xyz: Mat3,
    pub(crate) from_xyz: Mat3,
    pub(crate) to_oklab_lms: Mat3,
    pub(crate) from_oklab_lms: Mat3,
    pub(crate) to_srgb_linear: Mat3,
    pub(crate) from_srgb_linear: Mat3,
}

impl WorkingMatrices {
    pub(crate) fn of(to_xyz: Mat3) -> Self {
        let from_xyz = to_xyz
            .inverse()
            .expect("a working space's primaries span XYZ");
        Self {
            to_xyz,
            from_xyz,
            to_oklab_lms: XYZ_TO_OKLAB_LMS.mul(&to_xyz),
            from_oklab_lms: from_xyz.mul(&OKLAB_LMS_TO_XYZ),
            to_srgb_linear: XYZ_TO_SRGB_LINEAR.mul(&to_xyz),
            from_srgb_linear: from_xyz.mul(&SRGB_LINEAR_TO_XYZ),
        }
    }
}

impl CoreGlobals {
    pub(crate) fn cfa_colors(colors: &[u8]) -> UniformArray<[u32; 4], CFA_VEC4S> {
        assert!(
            colors.len() <= CFA_VEC4S * CFA_COLORS_PER_VEC4,
            "a CFA holds at most Cfa::MAX × Cfa::MAX colours"
        );
        let mut packed = [[0u32; 4]; CFA_VEC4S];
        for (i, &c) in colors.iter().enumerate() {
            packed[i / CFA_COLORS_PER_VEC4][i % CFA_COLORS_PER_VEC4] = c as u32;
        }
        UniformArray(packed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CoreBinding {
    Globals,
    Input,
    Atlas,
    Luts,
    Data,
    ProbeData,
}

impl CoreBinding {
    pub(crate) const ALL: [CoreBinding; 6] = [
        CoreBinding::Globals,
        CoreBinding::Input,
        CoreBinding::Atlas,
        CoreBinding::Luts,
        CoreBinding::Data,
        CoreBinding::ProbeData,
    ];

    pub(crate) fn index(self) -> u32 {
        self as u32
    }

    fn wgsl_var(self) -> String {
        match self {
            CoreBinding::Globals => {
                format!("var<uniform> core_globals: {}", CoreGlobals::WGSL_NAME)
            }
            CoreBinding::Input => "var core_input: texture_2d<f32>".into(),
            CoreBinding::Atlas => "var core_atlas: texture_2d<f32>".into(),
            CoreBinding::Luts => "var core_luts: texture_3d<f32>".into(),
            CoreBinding::Data => "var<storage, read> core_data: array<f32>".into(),
            CoreBinding::ProbeData => "var core_probe_tex: texture_2d<f32>".into(),
        }
    }

    pub(crate) fn layout_entry(self) -> wgpu::BindGroupLayoutEntry {
        let texture = |view_dimension| wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension,
            multisampled: false,
        };
        let buffer = |ty, has_dynamic_offset| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset,
            min_binding_size: None,
        };
        const STAGED_IN_THE_UNIFORM_RING: bool = true;
        let ty = match self {
            CoreBinding::Globals => {
                buffer(wgpu::BufferBindingType::Uniform, STAGED_IN_THE_UNIFORM_RING)
            }
            CoreBinding::Input | CoreBinding::Atlas | CoreBinding::ProbeData => {
                texture(wgpu::TextureViewDimension::D2)
            }
            CoreBinding::Luts => texture(wgpu::TextureViewDimension::D3),
            CoreBinding::Data => buffer(
                wgpu::BufferBindingType::Storage { read_only: true },
                !STAGED_IN_THE_UNIFORM_RING,
            ),
        };
        wgpu::BindGroupLayoutEntry {
            binding: self.index(),
            visibility: wgpu::ShaderStages::COMPUTE | wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        }
    }
}

impl WgslEnum for Blend {
    const ALL: &'static [Self] = &[
        Blend::Normal,
        Blend::Luminosity,
        Blend::Color,
        Blend::Multiply,
    ];

    fn wgsl_name(self) -> &'static str {
        match self {
            Blend::Normal => "core_internal_blend_normal",
            Blend::Luminosity => "core_internal_blend_luminosity",
            Blend::Color => "core_internal_blend_color",
            Blend::Multiply => "core_internal_blend_multiply",
        }
    }

    fn code(self) -> u32 {
        Blend::code(self)
    }
}

fn shared_constants() -> String {
    format!(
        "const core_internal_probe_row_floats: u32 = {PROBE_DATA_WIDTH}u;\n\
         const core_internal_atlas_width: u32 = {ATLAS_WIDTH}u;\n\
         const core_internal_largest_code: f32 = {}.0;\n",
        u8::MAX
    )
}

pub fn prelude() -> &'static str {
    static PRELUDE: OnceLock<String> = OnceLock::new();
    PRELUDE.get_or_init(|| {
        let bindings: String = (CoreBinding::ALL.iter())
            .map(|b| {
                format!(
                    "@group({CORE_GROUP}) @binding({}) {};\n",
                    b.index(),
                    b.wgsl_var()
                )
            })
            .collect();
        let param_structs: String = (core_param_structs().iter())
            .map(|t| struct_decl(t) + "\n")
            .collect();
        format!(
            "{}{bindings}{param_structs}{}{}{}{}",
            CoreGlobals::decl(),
            shared_constants(),
            wgsl_consts::<Blend>(),
            wgsl_consts::<super::BlobTexels>(),
            include_str!("prelude.wgsl")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::super::block::assert_matches_naga;
    use super::*;

    #[test]
    fn core_globals_lay_out_as_naga_reads_them() {
        assert_matches_naga::<CoreGlobals>(prelude());
    }

    #[test]
    fn every_core_binding_is_declared_at_its_index() {
        let module = super::super::parse(prelude()).expect("the prelude parses");
        for b in CoreBinding::ALL {
            let declared = (module.global_variables.iter()).find(|(_, g)| {
                g.binding.as_ref().map(|r| (r.group, r.binding)) == Some((CORE_GROUP, b.index()))
            });
            assert!(declared.is_some(), "{b:?} is declared at its index");
        }
    }
}
