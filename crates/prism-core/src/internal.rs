use crate::edit::Combine;
use crate::geom::Mat3;
use crate::package::{PackageError, expand_wgsl};
use crate::wgsl::assemble::{Bind, ShaderUnit, output_decls};
use crate::wgsl::block::{GpuBlock, UniformArray, WgslEnum, gpu_block, wgsl_consts};
use crate::wgsl::globals::PARAMS_GROUP;
use crate::wgsl::{WORKING, prelude};

const PARAMS_BINDING: u32 = 0;

pub(crate) trait InternalParams: GpuBlock {
    const SHADER: Internal;
}

macro_rules! internal_params {
    ($($shader:ident => $name:ident { $($field:ident: $ty:ty),* $(,)? })*) => {
        $(
            gpu_block! {
                pub(crate) struct $name as "P" { $($field: $ty),* }
            }
            impl InternalParams for $name {
                const SHADER: Internal = Internal::$shader;
            }
        )*

        #[cfg(test)]
        fn every_params_block_matches_its_shader() {
            $(tests::params_block_matches_its_shader::<$name>();)*
        }
    };
}

internal_params! {
    Resample => ResampleParams {
        source_to_working: Mat3,
        src_px_per_render_px: [f32; 2],
        src_size_full_res_px: [f32; 2],
    }
    ResampleInChunks => ResampleInChunksParams {
        source_to_working: Mat3,
        src_px_per_render_px: [f32; 2],
        src_size_full_res_px: [f32; 2],
    }
    ResampleWarp => ResampleWarpParams {
        source_to_working: Mat3,
        src_px_per_render_px: [f32; 2],
        src_size_full_res_px: [f32; 2],
        centre_src_px: [f32; 2],
        radius_normalisation_src_px: f32,
        t: UniformArray<[f32; 4], WARP_TABLE>,
    }
    LinearizeCodes => LinearizeCodesParams {
        value_of_each_code: UniformArray<[f32; 4], CODE_VALUE_ROWS>,
    }
    WbScale => WbScaleParams { wb: [f32; 3] }
    StampInto => StampIntoParams { read_from: [i32; 2], write_to: [i32; 2] }
    StampFromProxy => StampFromProxyParams {
        proxy_texel_under_tile_top_left: [f32; 2],
        proxy_px_per_output_px: f32,
    }
    ProxyDownsample => ProxyDownsampleParams {
        proxy_texel_under_tile_top_left: [f32; 2],
        proxy_px_per_output_px: f32,
    }
    MaskCombine => MaskCombineParams { mode: u32, density: f32, has_layers_before: u32, invert: u32 }
    MaskFinish => MaskFinishParams { invert: u32 }
    MaskMix => MaskMixParams { opacity: f32, invert: u32 }
    RangeSample => RangeSampleParams { analysis_px_per_render_px: f32 }
    GuidedMomentsH => GuidedMomentsHParams { analysis_px_per_render_px: f32, radius: i32 }
    GuidedMomentsV => GuidedMomentsVParams { radius: i32, eps: f32 }
    GuidedAbH => GuidedAbHParams { radius: i32 }
    GuidedAbV => GuidedAbVParams { radius: i32 }
    FilterBlend => FilterBlendParams { opacity: f32, blend: u32 }
}

const INTERNAL_WGSL: [(&str, &str); 19] = [
    ("resample.wgsl", include_str!("wgsl/internal/resample.wgsl")),
    (
        "resample_in_chunks.wgsl",
        include_str!("wgsl/internal/resample_in_chunks.wgsl"),
    ),
    (
        "resample_warp.wgsl",
        include_str!("wgsl/internal/resample_warp.wgsl"),
    ),
    (
        "linearize_codes.wgsl",
        include_str!("wgsl/internal/linearize_codes.wgsl"),
    ),
    ("wb_scale.wgsl", include_str!("wgsl/internal/wb_scale.wgsl")),
    (
        "stamp_into.wgsl",
        include_str!("wgsl/internal/stamp_into.wgsl"),
    ),
    (
        "sample_proxy.wgsl",
        include_str!("wgsl/internal/sample_proxy.wgsl"),
    ),
    (
        "mask_combine.wgsl",
        include_str!("wgsl/internal/mask_combine.wgsl"),
    ),
    (
        "mask_finish.wgsl",
        include_str!("wgsl/internal/mask_finish.wgsl"),
    ),
    ("mask_mix.wgsl", include_str!("wgsl/internal/mask_mix.wgsl")),
    (
        "range_safe.wgsl",
        include_str!("wgsl/internal/range_safe.wgsl"),
    ),
    (
        "range_sample.wgsl",
        include_str!("wgsl/internal/range_sample.wgsl"),
    ),
    (
        "guided_moments_h.wgsl",
        include_str!("wgsl/internal/guided_moments_h.wgsl"),
    ),
    (
        "guided_ab_h.wgsl",
        include_str!("wgsl/internal/guided_ab_h.wgsl"),
    ),
    (
        "guided_moments_v.wgsl",
        include_str!("wgsl/internal/guided_moments_v.wgsl"),
    ),
    (
        "guided_ab_v.wgsl",
        include_str!("wgsl/internal/guided_ab_v.wgsl"),
    ),
    (
        "filter_blend.wgsl",
        include_str!("wgsl/internal/filter_blend.wgsl"),
    ),
    ("encode.wgsl", include_str!("wgsl/internal/encode.wgsl")),
    (
        "mask_overlay.wgsl",
        include_str!("wgsl/internal/mask_overlay.wgsl"),
    ),
];

fn generated_wgsl(name: &str) -> Option<String> {
    match name {
        "generated/warp_table.wgsl" => Some(format!("const N: u32 = {WARP_TABLE}u;\n")),
        "generated/combine.wgsl" => Some(wgsl_consts::<Combine>()),
        "generated/encode_transfer.wgsl" => Some(wgsl_consts::<EncodeTransfer>()),
        _ => None,
    }
}

fn internal_wgsl_file(name: &str) -> Result<String, PackageError> {
    let written = || {
        INTERNAL_WGSL
            .iter()
            .find(|(file, _)| *file == name)
            .map(|(_, src)| src.to_string())
    };
    (generated_wgsl(name).or_else(written))
        .ok_or_else(|| PackageError::MissingFile(name.to_string()))
}

fn expanded_internal_wgsl(file: &str) -> String {
    expand_wgsl(file, &internal_wgsl_file)
        .unwrap_or_else(|e| panic!("internal shader `{file}` does not expand: {e}"))
}

fn unit<P: InternalParams>(file: &str, outputs: &[(&str, Bind)]) -> ShaderUnit {
    let src = format!(
        "{}\n{}{}{}",
        prelude(),
        P::uniform_decl(PARAMS_GROUP, PARAMS_BINDING, "p"),
        output_decls(outputs),
        expanded_internal_wgsl(file)
    );
    let module =
        crate::wgsl::validate(&src).unwrap_or_else(|e| panic!("internal shader invalid:\n{e}"));
    let g2 = outputs.iter().map(|(_, b)| b.clone()).collect();
    ShaderUnit::core(src, module, vec![Bind::RingUniform], g2)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Internal {
    Resample,
    ResampleInChunks,
    ResampleWarp,
    LinearizeCodes,
    WbScale,
    StampInto,
    StampFromProxy,
    ProxyDownsample,
    MaskCombine,
    MaskFinish,
    MaskMix,
    RangeSample,
    GuidedMomentsH,
    GuidedMomentsV,
    GuidedAbH,
    GuidedAbV,
    FilterBlend,
}

impl Internal {
    #[cfg(test)]
    const ALL: [Internal; 17] = [
        Internal::Resample,
        Internal::ResampleInChunks,
        Internal::ResampleWarp,
        Internal::LinearizeCodes,
        Internal::WbScale,
        Internal::StampInto,
        Internal::StampFromProxy,
        Internal::ProxyDownsample,
        Internal::MaskCombine,
        Internal::MaskFinish,
        Internal::MaskMix,
        Internal::RangeSample,
        Internal::GuidedMomentsH,
        Internal::GuidedMomentsV,
        Internal::GuidedAbH,
        Internal::GuidedAbV,
        Internal::FilterBlend,
    ];

    pub(crate) fn unit(self) -> ShaderUnit {
        match self {
            Internal::Resample => {
                unit::<ResampleParams>("resample.wgsl", &[("core_out", WORK_OUT)])
            }
            Internal::ResampleInChunks => {
                unit::<ResampleInChunksParams>("resample_in_chunks.wgsl", &[("core_out", WORK_OUT)])
            }
            Internal::ResampleWarp => {
                unit::<ResampleWarpParams>("resample_warp.wgsl", &[("core_out", WORK_OUT)])
            }
            Internal::LinearizeCodes => {
                unit::<LinearizeCodesParams>("linearize_codes.wgsl", &[("core_out", WORK_OUT)])
            }
            Internal::WbScale => unit::<WbScaleParams>("wb_scale.wgsl", &[("core_out", R32)]),
            Internal::StampInto => {
                unit::<StampIntoParams>("stamp_into.wgsl", &[("core_out", RGBA16_OUT)])
            }
            Internal::StampFromProxy => {
                unit::<StampFromProxyParams>("sample_proxy.wgsl", &[("core_out", WORK_OUT)])
            }
            Internal::ProxyDownsample => {
                unit::<ProxyDownsampleParams>("sample_proxy.wgsl", &[("core_out", RGBA16_OUT)])
            }
            Internal::MaskCombine => unit::<MaskCombineParams>(
                "mask_combine.wgsl",
                &[
                    ("tex_a", Bind::Texture),
                    ("tex_b", Bind::Texture),
                    ("core_out", R32),
                ],
            ),
            Internal::MaskFinish => {
                unit::<MaskFinishParams>("mask_finish.wgsl", &[("core_out", R32)])
            }
            Internal::MaskMix => unit::<MaskMixParams>(
                "mask_mix.wgsl",
                &[
                    ("tex_inner", Bind::Texture),
                    ("tex_mask", Bind::Texture),
                    ("core_out", WORK_OUT),
                ],
            ),
            Internal::RangeSample => {
                unit::<RangeSampleParams>("range_sample.wgsl", &[("core_out", R32)])
            }
            Internal::GuidedMomentsH => unit::<GuidedMomentsHParams>(
                "guided_moments_h.wgsl",
                &[("tex_mask", Bind::Texture), ("core_out", WORK_OUT)],
            ),
            Internal::GuidedMomentsV => {
                unit::<GuidedMomentsVParams>("guided_moments_v.wgsl", &[("core_out", RG32)])
            }
            Internal::GuidedAbH => {
                unit::<GuidedAbHParams>("guided_ab_h.wgsl", &[("core_out", RG32)])
            }
            Internal::GuidedAbV => unit::<GuidedAbVParams>(
                "guided_ab_v.wgsl",
                &[("tex_guide", Bind::Texture), ("core_out", R32)],
            ),
            Internal::FilterBlend => unit::<FilterBlendParams>(
                "filter_blend.wgsl",
                &[("tex_result", Bind::Texture), ("core_out", WORK_OUT)],
            ),
        }
    }
}

const WORK_OUT: Bind = Bind::StorageTex(WORKING);
const RGBA16_OUT: Bind = Bind::StorageTex(wgpu::TextureFormat::Rgba16Float);
const R32: Bind = Bind::StorageTex(wgpu::TextureFormat::R32Float);
const RG32: Bind = Bind::StorageTex(GUIDED_AB_FORMAT);
pub(crate) const GUIDED_AB_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;

pub const WARP_TABLE: usize = crate::warp::SAMPLES;

const CODES_OF_8_BITS: usize = 256;
const CODES_PER_ROW: usize = 4;
const CODE_VALUE_ROWS: usize = CODES_OF_8_BITS / CODES_PER_ROW;

impl LinearizeCodesParams {
    pub(crate) fn with_values(value_of_each_code: &[f32; CODES_OF_8_BITS]) -> Self {
        let (rows, _) = value_of_each_code.as_chunks::<CODES_PER_ROW>();
        Self {
            value_of_each_code: UniformArray(std::array::from_fn(|row| rows[row])),
        }
    }
}

impl WgslEnum for Combine {
    const ALL: &'static [Self] = &[Combine::Add, Combine::Subtract, Combine::Intersect];

    fn wgsl_name(self) -> &'static str {
        match self {
            Combine::Add => "COMBINE_ADD",
            Combine::Subtract => "COMBINE_SUBTRACT",
            Combine::Intersect => "COMBINE_INTERSECT",
        }
    }

    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncodeTransfer {
    Linear,
    Gamma,
    Srgb,
    Pq,
    Hlg,
    AtlasTable,
}

impl WgslEnum for EncodeTransfer {
    const ALL: &'static [Self] = &[
        EncodeTransfer::Linear,
        EncodeTransfer::Gamma,
        EncodeTransfer::Srgb,
        EncodeTransfer::Pq,
        EncodeTransfer::Hlg,
        EncodeTransfer::AtlasTable,
    ];

    fn wgsl_name(self) -> &'static str {
        match self {
            EncodeTransfer::Linear => "TF_LINEAR",
            EncodeTransfer::Gamma => "TF_GAMMA",
            EncodeTransfer::Srgb => "TF_SRGB",
            EncodeTransfer::Pq => "TF_PQ",
            EncodeTransfer::Hlg => "TF_HLG",
            EncodeTransfer::AtlasTable => "TF_ATLAS_TABLE",
        }
    }

    fn code(self) -> u32 {
        self as u32
    }
}

gpu_block! {
    pub(crate) struct EncodeParams as "E" {
        m: Mat3,
        origin: [i32; 2],
        tf: u32,
        gamma: f32,
        levels_0_for_float_output: f32,
        dither: u32,
        row: u32,
        pq_linear_per_working_one: f32,
        pq_peak_linear: f32,
        framebuffer_origin_px: [i32; 2],
    }
}

gpu_block! {
    pub(crate) struct MaskOverlayParams as "O" {
        origin: [i32; 2],
        opacity: f32,
        color: [f32; 3],
    }
}

pub fn mask_overlay_src() -> String {
    format!(
        "{}\n{}{}",
        prelude(),
        MaskOverlayParams::uniform_decl(PARAMS_GROUP, PARAMS_BINDING, "o"),
        expanded_internal_wgsl("mask_overlay.wgsl")
    )
}

pub fn encode_src() -> String {
    format!(
        "{}\n{}{}",
        prelude(),
        EncodeParams::uniform_decl(PARAMS_GROUP, PARAMS_BINDING, "e"),
        expanded_internal_wgsl("encode.wgsl")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wgsl::block::assert_matches_naga;

    pub(super) fn params_block_matches_its_shader<P: InternalParams>() {
        assert_matches_naga::<P>(&P::SHADER.unit().src);
    }

    #[test]
    fn every_core_shader_validates() {
        for shader in Internal::ALL {
            shader.unit();
        }
        crate::wgsl::validate(&encode_src()).unwrap();
        crate::wgsl::validate(&mask_overlay_src()).unwrap();
    }

    #[test]
    fn every_internal_params_block_lays_out_as_its_shader_reads_it() {
        every_params_block_matches_its_shader();
    }

    #[test]
    fn encode_params_lay_out_as_the_encode_shader_reads_them() {
        assert_matches_naga::<EncodeParams>(&encode_src());
    }

    #[test]
    fn mask_overlay_params_lay_out_as_the_overlay_shader_reads_them() {
        assert_matches_naga::<MaskOverlayParams>(&mask_overlay_src());
    }
}
