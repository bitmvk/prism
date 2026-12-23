use super::Engine;
use crate::geom::Size;
use crate::gpu::GpuContext;
use crate::lock::Leaf;

const WORKGROUP_SIDE: u32 = 8;
const HOW_UNIFORM_BYTES: usize = 16;

pub(crate) struct SampleEvery {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    latest_how: Leaf<Option<HowUniform>>,
}

struct HowUniform {
    how: [u32; 2],
    buffer: wgpu::Buffer,
}

impl SampleEvery {
    fn new(gpu: &GpuContext) -> Self {
        let device = &gpu.device;
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sample every"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                ),
                entry(
                    2,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ],
        });
        let module =
            crate::gpu::create_shader_module_from_wgsl(device, include_str!("sample_every.wgsl"));
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sample every"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("sample every"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: gpu.pipeline_cache(),
        });
        gpu.note_a_pipeline_compiled();
        Self {
            pipeline,
            layout,
            latest_how: Leaf::default(),
        }
    }

    fn how_buffer(&self, gpu: &GpuContext, stride: u32, holds_light: bool) -> wgpu::Buffer {
        let mut latest = self.latest_how.lock();
        let how = [stride, u32::from(holds_light)];
        if let Some(uniform) = latest.as_ref().filter(|u| u.how == how) {
            return uniform.buffer.clone();
        }
        let mut block = [0u8; HOW_UNIFORM_BYTES];
        block[..size_of_val(&how)].copy_from_slice(bytemuck::bytes_of(&how));
        let buffer = crate::gpu::uniform(gpu, &block);
        *latest = Some(HowUniform {
            how,
            buffer: buffer.clone(),
        });
        buffer
    }
}

fn sampled_size(width: u32, height: u32, stride: u32) -> Size {
    Size::new(width.div_ceil(stride), height.div_ceil(stride))
}

impl Engine {
    pub fn display_sampled_every(&self, display: &wgpu::Texture, stride: u32) -> wgpu::Texture {
        assert!(stride >= 1, "a stride of {stride} samples no texel");
        assert!(
            super::encode::is_a_display_format(display.format()),
            "only a display texture is sampled"
        );
        let holds_light = display.format() == super::encode::HDR_DISPLAY_FORMAT;
        let size = sampled_size(display.width(), display.height(), stride);
        let gpu = &self.gpu;
        let sampled = gpu
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("sampled display"),
                size: wgpu::Extent3d {
                    width: size.w.max(1),
                    height: size.h.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: crate::gpu::srgb_view_of(wgpu::TextureFormat::Rgba8Unorm),
            })
            .handed_to_the_caller();
        let pass = self.sample_every.get_or_init(|| SampleEvery::new(gpu));
        let how_buffer = pass.how_buffer(gpu, stride, holds_light);
        let group = gpu.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sample every"),
            layout: &pass.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &display.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &sampled.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: how_buffer.as_entire_binding(),
                },
            ],
        });
        let mut commands = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("sample every"),
            });
        {
            let mut compute = commands.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sample every"),
                timestamp_writes: None,
            });
            compute.set_pipeline(&pass.pipeline);
            compute.set_bind_group(0, &group, &[]);
            compute.dispatch_workgroups(
                size.w.div_ceil(WORKGROUP_SIDE),
                size.h.div_ceil(WORKGROUP_SIDE),
                1,
            );
        }
        gpu.submit([commands.finish()]);
        sampled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{DeviceLimits, Registry};

    #[test]
    fn sampling_every_third_texel_copies_exactly_those_texels_with_opaque_alpha() {
        const STRIDE: u32 = 3;
        let gpu = crate::testing::gpu();
        let eng =
            crate::engine::KeyedEngine::new(gpu.clone(), Registry::new(DeviceLimits::DESKTOP))
                .engine;
        let (w, h) = (10u32, 7u32);
        let code = |x: u32, y: u32| [(x * 20) as u8, (y * 30) as u8, (x + y) as u8, 7u8];
        let texels: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| code(x, y)))
            .collect();
        let display = super::super::display_texture(&gpu, Size::new(w, h));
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
        let sampled = eng.display_sampled_every(&display, STRIDE);
        let size = sampled_size(w, h, STRIDE);
        assert_eq!((sampled.width(), sampled.height()), (size.w, size.h));
        let read = crate::gpu::read_texture_raw(&gpu, &sampled).unwrap();
        let expected: Vec<u8> = (0..size.h)
            .flat_map(|y| {
                (0..size.w).flat_map(move |x| {
                    let [r, g, b, _] = code(x * STRIDE, y * STRIDE);
                    [r, g, b, u8::MAX]
                })
            })
            .collect();
        assert_eq!(read, expected);
    }

    #[test]
    fn previews_sampled_at_one_stride_share_its_uniform_buffer() {
        let gpu = crate::testing::gpu();
        let eng = crate::engine::KeyedEngine::new(gpu, Registry::new(DeviceLimits::DESKTOP)).engine;
        let display = super::super::display_texture(eng.gpu(), Size::new(8, 8));
        let before = eng.debug_stats().gpu.buffers_created;
        let sizes: Vec<u32> = [2, 2, 4, 4]
            .map(|stride| eng.display_sampled_every(&display, stride).width())
            .into();
        assert_eq!(sizes, [4, 4, 2, 2]);
        assert_eq!(eng.debug_stats().gpu.buffers_created - before, 2);
    }
}
