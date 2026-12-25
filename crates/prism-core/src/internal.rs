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

macro_rules! internal_shaders {
    ($(
        $shader:ident from $file:literal binding [$($bound:ident: $bind:expr),*]
            => $name:ident { $($field:ident: $ty:ty),* $(,)? }
    )*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub(crate) enum Internal { $($shader),* }

        impl Internal {
            #[cfg(test)]
            const ALL: &[Internal] = &[$(Internal::$shader),*];

            pub(crate) fn unit(self) -> ShaderUnit {
                match self {
                    $(Internal::$shader => {
                        unit::<$name>($file, &[$((stringify!($bound), $bind)),*])
                    })*
                }
            }
        }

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

internal_shaders! {
    Resample from "resample.wgsl" binding [core_out: WORK_OUT] => ResampleParams {
        source_to_working: Mat3,
        src_px_per_render_px: [f32; 2],
        src_size_full_res_px: [f32; 2],
    }
    ResampleInChunks from "resample_in_chunks.wgsl" binding [core_out: WORK_OUT]
        => ResampleInChunksParams {
        source_to_working: Mat3,
        src_px_per_render_px: [f32; 2],
        src_size_full_res_px: [f32; 2],
        render_origin_px: [i32; 2],
    }
    ResampleCodesInChunks from "resample_codes_in_chunks.wgsl" binding [core_out: WORK_OUT]
        => ResampleCodesInChunksParams {
        source_to_working: Mat3,
        src_px_per_render_px: [f32; 2],
        src_size_full_res_px: [f32; 2],
        render_origin_px: [i32; 2],
        value_of_each_code: UniformArray<[f32; 4], CODE_VALUE_ROWS>,
    }
    ResampleWarp from "resample_warp.wgsl" binding [core_out: WORK_OUT] => ResampleWarpParams {
        source_to_working: Mat3,
        src_px_per_render_px: [f32; 2],
        src_size_full_res_px: [f32; 2],
        centre_src_px: [f32; 2],
        radius_normalisation_src_px: f32,
        t: UniformArray<[f32; 4], WARP_TABLE>,
    }
    LinearizeCodes from "linearize_codes.wgsl" binding [core_out: WORK_OUT]
        => LinearizeCodesParams {
        value_of_each_code: UniformArray<[f32; 4], CODE_VALUE_ROWS>,
    }
    WbScale from "wb_scale.wgsl" binding [core_out: R32] => WbScaleParams { wb: [f32; 3] }
    StampInto from "stamp_into.wgsl" binding [core_out: RGBA16_OUT]
        => StampIntoParams { read_from: [i32; 2], write_to: [i32; 2] }
    StampFromProxy from "sample_proxy.wgsl" binding [core_out: WORK_OUT] => StampFromProxyParams {
        proxy_texel_under_tile_top_left: [f32; 2],
        proxy_px_per_output_px: f32,
    }
    ProxyDownsample from "sample_proxy.wgsl" binding [core_out: RGBA16_OUT]
        => ProxyDownsampleParams {
        proxy_texel_under_tile_top_left: [f32; 2],
        proxy_px_per_output_px: f32,
    }
    MaskCombine from "mask_combine.wgsl" binding [
        tex_a: Bind::Texture,
        tex_b: Bind::Texture,
        core_out: R32
    ] => MaskCombineParams { mode: u32, density: f32, has_layers_before: u32, invert: u32 }
    MaskFinish from "mask_finish.wgsl" binding [core_out: R32] => MaskFinishParams { invert: u32 }
    MaskMix from "mask_mix.wgsl" binding [
        tex_inner: Bind::Texture,
        tex_mask: Bind::Texture,
        core_out: WORK_OUT
    ] => MaskMixParams { opacity: f32, invert: u32 }
    MaskMixPlate from "mask_mix_plate.wgsl" binding [
        tex_inner: Bind::Texture,
        tex_mask: Bind::Texture,
        tex_plate: Bind::Texture,
        core_out: WORK_OUT
    ] => MaskMixPlateParams { opacity: f32, invert: u32 }
    PlateGatherH from "plate_gather_h.wgsl" binding [
        tex_matte: Bind::Texture,
        tex_estimate: Bind::Texture,
        core_out: WORK_OUT
    ] => PlateGatherHParams { side: u32, taps_per_side: i32, step_px: i32 }
    PlateGatherV from "plate_gather_v.wgsl" binding [tex_across: Bind::Texture, core_out: WORK_OUT]
        => PlateGatherVParams { taps_per_side: i32, step_px: i32 }
    PlateFuse from "plate_fuse.wgsl" binding [
        tex_matte: Bind::Texture,
        tex_fore: Bind::Texture,
        tex_back: Bind::Texture,
        core_out: WORK_OUT
    ] => PlateFuseParams { side: u32 }
    PlateChoose from "plate_choose.wgsl" binding [
        tex_matte: Bind::Texture,
        tex_fore: Bind::Texture,
        tex_back: Bind::Texture,
        tex_selects_fore: Bind::Texture,
        tex_selects_back: Bind::Texture,
        core_out: WORK_OUT
    ] => PlateChooseParams { invert: u32 }
    RangeSample from "range_sample.wgsl" binding [core_out: R32]
        => RangeSampleParams { analysis_px_per_render_px: f32 }
    RangePrefilterMomentsH from "range_prefilter_moments_h.wgsl" binding [core_out: WORK_OUT]
        => RangePrefilterMomentsHParams { radius: i32 }
    RangePrefilterSolveV from "range_prefilter_solve_v.wgsl" binding [core_out: WORK_OUT]
        => RangePrefilterSolveVParams { radius: i32, eps: f32 }
    RangePrefilterCoefficientsH from "range_prefilter_coefficients_h.wgsl" binding [
        core_out: WORK_OUT
    ] => RangePrefilterCoefficientsHParams { radius: i32 }
    RangePrefilterCoefficientsV from "range_prefilter_coefficients_v.wgsl" binding [
        core_out: RGBA16_OUT
    ] => RangePrefilterCoefficientsVParams { radius: i32 }
    RangePrefilterApply from "range_prefilter_apply.wgsl" binding [
        tex_coefficients: Bind::Texture,
        core_out: WORK_OUT
    ] => RangePrefilterApplyParams { analysis_px_per_render_px: f32 }
    FilterBlend from "filter_blend.wgsl" binding [tex_result: Bind::Texture, core_out: WORK_OUT]
        => FilterBlendParams { opacity: f32, blend: u32 }
    OutputSharpenBaseH from "output_sharpen_base_h.wgsl" binding [core_out: R32]
        => OutputSharpenBaseHParams { sigma_px: f32 }
    OutputSharpenBaseV from "output_sharpen_base_v.wgsl" binding [
        tex_across: Bind::Texture,
        core_out: RG32
    ] => OutputSharpenBaseVParams { sigma_px: f32 }
    OutputSharpenFinish from "output_sharpen_finish.wgsl" binding [
        tex_levels: Bind::Texture,
        core_out: WORK_OUT
    ] => OutputSharpenFinishParams { sigma_px: f32, strength: f32 }
}

macro_rules! internal_files {
    ($($file:literal)*) => {
        &[$(($file, include_str!(concat!("wgsl/internal/", $file)))),*]
    };
}

const INTERNAL_WGSL: &[(&str, &str)] = internal_files! {
    "resample.wgsl"
    "resample_in_chunks.wgsl"
    "resample_warp.wgsl"
    "linearize_codes.wgsl"
    "wb_scale.wgsl"
    "resample_in_chunks_main.wgsl"
    "resample_codes_in_chunks.wgsl"
    "value_of_each_code.wgsl"
    "stamp_into.wgsl"
    "sample_proxy.wgsl"
    "mask_combine.wgsl"
    "mask_finish.wgsl"
    "mask_mix.wgsl"
    "mask_mix_plate.wgsl"
    "plate_gather_h.wgsl"
    "plate_gather_v.wgsl"
    "plate_fuse.wgsl"
    "plate_choose.wgsl"
    "range_safe.wgsl"
    "range_sample.wgsl"
    "range_prefilter.wgsl"
    "range_prefilter_box.wgsl"
    "range_prefilter_moments_h.wgsl"
    "range_prefilter_solve_v.wgsl"
    "range_prefilter_coefficients_h.wgsl"
    "range_prefilter_coefficients_v.wgsl"
    "range_prefilter_apply.wgsl"
    "filter_blend.wgsl"
    "output_sharpen_kernel.wgsl"
    "output_sharpen_base_h.wgsl"
    "output_sharpen_base_v.wgsl"
    "output_sharpen_finish.wgsl"
    "encode.wgsl"
    "mask_overlay.wgsl"
};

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
