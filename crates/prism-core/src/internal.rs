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
        render_origin_px: [i32; 2],
    }
    ResampleCodesInChunks => ResampleCodesInChunksParams {
        source_to_working: Mat3,
        src_px_per_render_px: [f32; 2],
        src_size_full_res_px: [f32; 2],
        render_origin_px: [i32; 2],
        value_of_each_code: UniformArray<[f32; 4], CODE_VALUE_ROWS>,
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
    MaskMixPlate => MaskMixPlateParams { opacity: f32, invert: u32 }
    PlateGatherH => PlateGatherHParams { side: u32, taps_per_side: i32, step_px: i32 }
    PlateGatherV => PlateGatherVParams { taps_per_side: i32, step_px: i32 }
    PlateFuse => PlateFuseParams { side: u32 }
    PlateChoose => PlateChooseParams { invert: u32 }
    RangeSample => RangeSampleParams { analysis_px_per_render_px: f32 }
    RangePrefilterMomentsH => RangePrefilterMomentsHParams { radius: i32 }
    RangePrefilterSolveV => RangePrefilterSolveVParams { radius: i32, eps: f32 }
    RangePrefilterCoefficientsH => RangePrefilterCoefficientsHParams { radius: i32 }
    RangePrefilterCoefficientsV => RangePrefilterCoefficientsVParams { radius: i32 }
    RangePrefilterApply => RangePrefilterApplyParams { analysis_px_per_render_px: f32 }
    FilterBlend => FilterBlendParams { opacity: f32, blend: u32 }
    OutputSharpenBaseH => OutputSharpenBaseHParams { sigma_px: f32 }
    OutputSharpenBaseV => OutputSharpenBaseVParams { sigma_px: f32 }
    OutputSharpenFinish => OutputSharpenFinishParams { sigma_px: f32, strength: f32 }
}

const INTERNAL_WGSL: [(&str, &str); 34] = [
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
        "resample_in_chunks_main.wgsl",
        include_str!("wgsl/internal/resample_in_chunks_main.wgsl"),
    ),
    (
        "resample_codes_in_chunks.wgsl",
        include_str!("wgsl/internal/resample_codes_in_chunks.wgsl"),
    ),
    (
        "value_of_each_code.wgsl",
        include_str!("wgsl/internal/value_of_each_code.wgsl"),
    ),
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
        "mask_mix_plate.wgsl",
        include_str!("wgsl/internal/mask_mix_plate.wgsl"),
    ),
    (
        "plate_gather_h.wgsl",
        include_str!("wgsl/internal/plate_gather_h.wgsl"),
    ),
    (
        "plate_gather_v.wgsl",
        include_str!("wgsl/internal/plate_gather_v.wgsl"),
    ),
    (
        "plate_fuse.wgsl",
        include_str!("wgsl/internal/plate_fuse.wgsl"),
    ),
    (
        "plate_choose.wgsl",
        include_str!("wgsl/internal/plate_choose.wgsl"),
    ),
    (
        "range_safe.wgsl",
        include_str!("wgsl/internal/range_safe.wgsl"),
    ),
    (
        "range_sample.wgsl",
        include_str!("wgsl/internal/range_sample.wgsl"),
    ),
    (
        "range_prefilter.wgsl",
        include_str!("wgsl/internal/range_prefilter.wgsl"),
    ),
    (
        "range_prefilter_box.wgsl",
        include_str!("wgsl/internal/range_prefilter_box.wgsl"),
    ),
    (
        "range_prefilter_moments_h.wgsl",
        include_str!("wgsl/internal/range_prefilter_moments_h.wgsl"),
    ),
    (
        "range_prefilter_solve_v.wgsl",
        include_str!("wgsl/internal/range_prefilter_solve_v.wgsl"),
    ),
    (
        "range_prefilter_coefficients_h.wgsl",
        include_str!("wgsl/internal/range_prefilter_coefficients_h.wgsl"),
    ),
    (
        "range_prefilter_coefficients_v.wgsl",
        include_str!("wgsl/internal/range_prefilter_coefficients_v.wgsl"),
    ),
    (
        "range_prefilter_apply.wgsl",
        include_str!("wgsl/internal/range_prefilter_apply.wgsl"),
    ),
    (
        "filter_blend.wgsl",
        include_str!("wgsl/internal/filter_blend.wgsl"),
    ),
    (
        "output_sharpen_kernel.wgsl",
        include_str!("wgsl/internal/output_sharpen_kernel.wgsl"),
    ),
    (
        "output_sharpen_base_h.wgsl",
        include_str!("wgsl/internal/output_sharpen_base_h.wgsl"),
    ),
    (
        "output_sharpen_base_v.wgsl",
        include_str!("wgsl/internal/output_sharpen_base_v.wgsl"),
    ),
    (
        "output_sharpen_finish.wgsl",
        include_str!("wgsl/internal/output_sharpen_finish.wgsl"),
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
        "generated/plate_side.wgsl" => Some(wgsl_consts::<PlateSide>()),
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
    let validated = crate::wgsl::ValidatedModule::of_source(&src)
        .unwrap_or_else(|e| panic!("internal shader invalid:\n{e}"));
    let g2 = outputs.iter().map(|(_, b)| b.clone()).collect();
    ShaderUnit::core(src, validated, vec![Bind::RingUniform], g2)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Internal {
    Resample,
    ResampleInChunks,
    ResampleCodesInChunks,
    ResampleWarp,
    LinearizeCodes,
    WbScale,
    StampInto,
    StampFromProxy,
    ProxyDownsample,
    MaskCombine,
    MaskFinish,
    MaskMix,
    MaskMixPlate,
    PlateGatherH,
    PlateGatherV,
    PlateFuse,
    PlateChoose,
    RangeSample,
    RangePrefilterMomentsH,
    RangePrefilterSolveV,
    RangePrefilterCoefficientsH,
    RangePrefilterCoefficientsV,
    RangePrefilterApply,
    FilterBlend,
    OutputSharpenBaseH,
    OutputSharpenBaseV,
    OutputSharpenFinish,
}

impl Internal {
    #[cfg(test)]
    const ALL: [Internal; 27] = [
        Internal::Resample,
        Internal::ResampleInChunks,
        Internal::ResampleCodesInChunks,
        Internal::ResampleWarp,
        Internal::LinearizeCodes,
        Internal::WbScale,
        Internal::StampInto,
        Internal::StampFromProxy,
        Internal::ProxyDownsample,
        Internal::MaskCombine,
        Internal::MaskFinish,
        Internal::MaskMix,
        Internal::MaskMixPlate,
        Internal::PlateGatherH,
        Internal::PlateGatherV,
        Internal::PlateFuse,
        Internal::PlateChoose,
        Internal::RangeSample,
        Internal::RangePrefilterMomentsH,
        Internal::RangePrefilterSolveV,
        Internal::RangePrefilterCoefficientsH,
        Internal::RangePrefilterCoefficientsV,
        Internal::RangePrefilterApply,
        Internal::FilterBlend,
        Internal::OutputSharpenBaseH,
        Internal::OutputSharpenBaseV,
        Internal::OutputSharpenFinish,
    ];

    pub(crate) fn unit(self) -> ShaderUnit {
        match self {
            Internal::Resample => {
                unit::<ResampleParams>("resample.wgsl", &[("core_out", WORK_OUT)])
            }
            Internal::ResampleInChunks => {
                unit::<ResampleInChunksParams>("resample_in_chunks.wgsl", &[("core_out", WORK_OUT)])
            }
            Internal::ResampleCodesInChunks => unit::<ResampleCodesInChunksParams>(
                "resample_codes_in_chunks.wgsl",
                &[("core_out", WORK_OUT)],
            ),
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
            Internal::MaskMixPlate => unit::<MaskMixPlateParams>(
                "mask_mix_plate.wgsl",
                &[
                    ("tex_inner", Bind::Texture),
                    ("tex_mask", Bind::Texture),
                    ("tex_plate", Bind::Texture),
                    ("core_out", WORK_OUT),
                ],
            ),
            Internal::PlateGatherH => unit::<PlateGatherHParams>(
                "plate_gather_h.wgsl",
                &[
                    ("tex_matte", Bind::Texture),
                    ("tex_estimate", Bind::Texture),
                    ("core_out", WORK_OUT),
                ],
            ),
            Internal::PlateGatherV => unit::<PlateGatherVParams>(
                "plate_gather_v.wgsl",
                &[("tex_across", Bind::Texture), ("core_out", WORK_OUT)],
            ),
            Internal::PlateFuse => unit::<PlateFuseParams>(
                "plate_fuse.wgsl",
                &[
                    ("tex_matte", Bind::Texture),
                    ("tex_fore", Bind::Texture),
                    ("tex_back", Bind::Texture),
                    ("core_out", WORK_OUT),
                ],
            ),
            Internal::PlateChoose => unit::<PlateChooseParams>(
                "plate_choose.wgsl",
                &[
                    ("tex_matte", Bind::Texture),
                    ("tex_fore", Bind::Texture),
                    ("tex_back", Bind::Texture),
                    ("tex_selects_fore", Bind::Texture),
                    ("tex_selects_back", Bind::Texture),
                    ("core_out", WORK_OUT),
                ],
            ),
            Internal::RangeSample => {
                unit::<RangeSampleParams>("range_sample.wgsl", &[("core_out", R32)])
            }
            Internal::RangePrefilterMomentsH => unit::<RangePrefilterMomentsHParams>(
                "range_prefilter_moments_h.wgsl",
                &[("core_out", WORK_OUT)],
            ),
            Internal::RangePrefilterSolveV => unit::<RangePrefilterSolveVParams>(
                "range_prefilter_solve_v.wgsl",
                &[("core_out", WORK_OUT)],
            ),
            Internal::RangePrefilterCoefficientsH => unit::<RangePrefilterCoefficientsHParams>(
                "range_prefilter_coefficients_h.wgsl",
                &[("core_out", WORK_OUT)],
            ),
            Internal::RangePrefilterCoefficientsV => unit::<RangePrefilterCoefficientsVParams>(
                "range_prefilter_coefficients_v.wgsl",
                &[("core_out", RGBA16_OUT)],
            ),
            Internal::RangePrefilterApply => unit::<RangePrefilterApplyParams>(
                "range_prefilter_apply.wgsl",
                &[("tex_coefficients", Bind::Texture), ("core_out", WORK_OUT)],
            ),
            Internal::FilterBlend => unit::<FilterBlendParams>(
                "filter_blend.wgsl",
                &[("tex_result", Bind::Texture), ("core_out", WORK_OUT)],
            ),
            Internal::OutputSharpenBaseH => {
                unit::<OutputSharpenBaseHParams>("output_sharpen_base_h.wgsl", &[("core_out", R32)])
            }
            Internal::OutputSharpenBaseV => unit::<OutputSharpenBaseVParams>(
                "output_sharpen_base_v.wgsl",
                &[("tex_across", Bind::Texture), ("core_out", RG32)],
            ),
            Internal::OutputSharpenFinish => unit::<OutputSharpenFinishParams>(
                "output_sharpen_finish.wgsl",
                &[("tex_levels", Bind::Texture), ("core_out", WORK_OUT)],
            ),
        }
    }
}

const WORK_OUT: Bind = Bind::StorageTex(WORKING);
const RGBA16_OUT: Bind = Bind::StorageTex(wgpu::TextureFormat::Rgba16Float);
const R32: Bind = Bind::StorageTex(wgpu::TextureFormat::R32Float);
const RG32: Bind = Bind::StorageTex(TWO_CHANNEL_FORMAT);
pub(crate) const TWO_CHANNEL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;

pub const WARP_TABLE: usize = crate::warp::SAMPLES;

const CODES_OF_8_BITS: usize = 256;
const CODES_PER_ROW: usize = 4;
const CODE_VALUE_ROWS: usize = CODES_OF_8_BITS / CODES_PER_ROW;

pub(crate) fn code_value_rows(
    value_of_each_code: &[f32; CODES_OF_8_BITS],
) -> UniformArray<[f32; CODES_PER_ROW], CODE_VALUE_ROWS> {
    let (rows, _) = value_of_each_code.as_chunks::<CODES_PER_ROW>();
    UniformArray(std::array::from_fn(|row| rows[row]))
}

impl ResampleInChunksParams {
    pub(crate) fn of_codes(
        self,
        value_of_each_code: &[f32; CODES_OF_8_BITS],
    ) -> ResampleCodesInChunksParams {
        ResampleCodesInChunksParams {
            source_to_working: self.source_to_working,
            src_px_per_render_px: self.src_px_per_render_px,
            src_size_full_res_px: self.src_size_full_res_px,
            render_origin_px: self.render_origin_px,
            value_of_each_code: code_value_rows(value_of_each_code),
        }
    }
}

pub(crate) struct ResampleOfAPass {
    pub(crate) uniform: String,
    pub(crate) wgsl: String,
}

pub(crate) fn resample_in_chunks_of_a_pass() -> ResampleOfAPass {
    ResampleOfAPass {
        uniform: ResampleInChunksParams::uniform_decl(PARAMS_GROUP, PARAMS_BINDING, "p"),
        wgsl: expanded_internal_wgsl("resample_in_chunks_main.wgsl"),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlateSide {
    Fore,
    Back,
}

impl WgslEnum for PlateSide {
    const ALL: &'static [Self] = &[PlateSide::Fore, PlateSide::Back];

    fn wgsl_name(self) -> &'static str {
        match self {
            PlateSide::Fore => "PLATE_FORE",
            PlateSide::Back => "PLATE_BACK",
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
        working_to_output: Mat3,
        working_to_inset: Mat3,
        inset_to_output: Mat3,
        output_to_oklab_lms: Mat3,
        oklab_lms_to_output: Mat3,
        origin: [i32; 2],
        framebuffer_origin_px: [i32; 2],
        tf: u32,
        gamma: f32,
        levels_0_for_float_output: f32,
        dither: u32,
        row: u32,
        signal_per_working_one: f32,
        peak: f32,
        light_is_scene_referred: u32,
        scene_curve_ceiling: f32,
        scene_curve_power: f32,
        scene_curve_half_ceiling_power: f32,
        scene_diffuse_white: f32,
        scene_curve_slope_at_diffuse_white: f32,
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
