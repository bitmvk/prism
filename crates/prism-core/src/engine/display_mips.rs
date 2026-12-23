use super::Engine;
use crate::geom::Size;
use crate::gpu::GpuContext;

pub(super) const DISPLAY_MIP_LEVELS_AT_MOST: u32 = 6;
const FULL_SCREEN_TRIANGLE_VERTICES: u32 = 3;

pub(super) fn display_mip_levels(size: Size) -> u32 {
    let longest = size.w.max(size.h).max(1);
    (u32::BITS - longest.leading_zeros()).min(DISPLAY_MIP_LEVELS_AT_MOST)
}

pub(crate) fn mip_zero_view(tex: &wgpu::Texture) -> wgpu::TextureView {
    tex.create_view(&wgpu::TextureViewDescriptor {
        base_mip_level: 0,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

fn format_whose_average_is_of_light(display: wgpu::TextureFormat) -> wgpu::TextureFormat {
    display.add_srgb_suffix()
}

pub(crate) struct DisplayMips {
    averaged_as: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl DisplayMips {
    fn new(gpu: &GpuContext, averaged_as: wgpu::TextureFormat) -> Self {
        let device = &gpu.device;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("display mips"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let module =
            crate::gpu::create_shader_module_from_wgsl(device, include_str!("display_mips.wgsl"));
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("display mips"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("display mips"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: averaged_as,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: gpu.pipeline_cache(),
        });
        gpu.note_a_pipeline_compiled();
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("display mips"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            averaged_as,
            pipeline,
            layout,
            sampler,
        }
    }

    fn level_view(&self, tex: &wgpu::Texture, level: u32) -> wgpu::TextureView {
        tex.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.averaged_as),
            base_mip_level: level,
            mip_level_count: Some(1),
            ..Default::default()
        })
    }

    fn record(&self, gpu: &GpuContext, commands: &mut wgpu::CommandEncoder, tex: &wgpu::Texture) {
        for level in 1..tex.mip_level_count() {
            let finer = self.level_view(tex, level - 1);
            let coarser = self.level_view(tex, level);
            let group = gpu.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("display mips"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&finer),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            let mut pass = commands.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("display mips"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &coarser,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..FULL_SCREEN_TRIANGLE_VERTICES, 0..1);
        }
    }
}

impl Engine {
    pub fn fill_display_mips(&self, display: &wgpu::Texture) {
        let format = display.format();
        assert!(
            super::encode::is_a_display_format(format),
            "only a display texture has mips that average its light"
        );
        if display.mip_level_count() < 2 {
            return;
        }
        let gpu = &self.gpu;
        let mips = match format {
            super::encode::HDR_DISPLAY_FORMAT => &self.hdr_display_mips,
            _ => &self.display_mips,
        }
        .get_or_init(|| DisplayMips::new(gpu, format_whose_average_is_of_light(format)));
        let mut commands = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("display mips"),
            });
        mips.record(gpu, &mut commands, display);
        gpu.submit([commands.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{DeviceLimits, Registry};

    fn srgb_decoded(code: u8) -> f32 {
        let v = code as f32 / u8::MAX as f32;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    #[test]
    fn a_display_texture_keeps_at_most_six_levels_down_to_one_texel() {
        assert_eq!(display_mip_levels(Size::new(1, 1)), 1);
        assert_eq!(display_mip_levels(Size::new(2, 1)), 2);
        assert_eq!(display_mip_levels(Size::new(17, 9)), 5);
        assert_eq!(
            display_mip_levels(Size::new(4000, 3000)),
            DISPLAY_MIP_LEVELS_AT_MOST
        );
    }

    #[test]
    fn each_display_level_averages_the_light_of_four_finer_texels() {
        const BLACK: u8 = 0;
        const WHITE: u8 = u8::MAX;
        let gpu = crate::testing::gpu();
        let eng =
            crate::engine::KeyedEngine::new(gpu.clone(), Registry::new(DeviceLimits::DESKTOP))
                .engine;
        let (w, h) = (4u32, 4u32);
        let code = |x: u32, y: u32| {
            if (x + y).is_multiple_of(2) {
                BLACK
            } else {
                WHITE
            }
        };
        let texels: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| [code(x, y), code(x, y), code(x, y), WHITE]))
            .collect();
        let display = super::super::display_texture(&gpu, Size::new(w, h));
        assert_eq!(display.mip_level_count(), 3);
        gpu.queue.write_texture(
            display.as_image_copy(),
            &texels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: None,
            },
            display.size(),
        );
        eng.fill_display_mips(&display);
        let level_one = gpu.create_texture(&wgpu::TextureDescriptor {
            label: Some("level one"),
            size: wgpu::Extent3d {
                width: w / 2,
                height: h / 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: super::super::encode::DISPLAY_FORMAT,
            usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let level_one = level_one.handed_to_the_caller();
        let mut commands = gpu.device.create_command_encoder(&Default::default());
        commands.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                mip_level: 1,
                ..display.as_image_copy()
            },
            level_one.as_image_copy(),
            level_one.size(),
        );
        gpu.submit([commands.finish()]);
        let read = crate::gpu::read_texture_raw(&gpu, &level_one).unwrap();
        let half_light = (srgb_decoded(BLACK) + srgb_decoded(WHITE)) / 2.0;
        for &[r, _, _, a] in read.as_chunks::<4>().0 {
            assert!(
                (srgb_decoded(r) - half_light).abs() < 0.01,
                "a level holds half the light of a checkerboard, not half its codes: {r}"
            );
            assert_eq!(a, WHITE, "an opaque display stays opaque");
        }
    }
}
