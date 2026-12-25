use super::*;
use crate::wgsl::PlacedLut;

fn blob_texels(b: &Blob) -> (wgpu::TextureFormat, std::borrow::Cow<'_, [u8]>) {
    use std::borrow::Cow;
    use wgpu::TextureFormat as F;
    assert!(
        (1..=4).contains(&b.channels),
        "validation rejects blobs with {} channels before they are uploaded",
        b.channels
    );
    fn opaque_alpha<T: Copy>(texels: &[T], opaque: T) -> Vec<T> {
        texels
            .chunks(3)
            .flat_map(|c| [c[0], c[1], c[2], opaque])
            .collect()
    }
    match &b.data {
        BlobData::F32(values) => match b.channels {
            1 => (F::R32Float, Cow::Borrowed(bytemuck::cast_slice(values))),
            2 => (F::Rg32Float, Cow::Borrowed(bytemuck::cast_slice(values))),
            3 => (
                F::Rgba32Float,
                Cow::Owned(bytemuck::cast_slice(&opaque_alpha(values, 1.0)).to_vec()),
            ),
            _ => (F::Rgba32Float, Cow::Borrowed(bytemuck::cast_slice(values))),
        },
        BlobData::U8(codes) => match b.channels {
            1 => (F::R8Unorm, Cow::Borrowed(codes.as_slice())),
            2 => (F::Rg8Unorm, Cow::Borrowed(codes.as_slice())),
            3 => (F::Rgba8Unorm, Cow::Owned(opaque_alpha(codes, u8::MAX))),
            _ => (F::Rgba8Unorm, Cow::Borrowed(codes.as_slice())),
        },
    }
}

const RGBA16F_TEXEL_BYTES: usize = 8;

fn upload_atlas(gpu: &GpuContext, rows: usize, texels: &[[f32; 4]]) -> Img {
    Img::upload_pod(
        gpu,
        Size::new(ATLAS_WIDTH as u32, rows as u32),
        wgpu::TextureFormat::Rgba32Float,
        texels,
        "atlas",
    )
}

fn lut_volume(gpu: &GpuContext, luts: &[PlacedLut]) -> (LutVolume, u64) {
    let side = luts.iter().map(|l| l.size).max().unwrap_or(1);
    let slices = luts.iter().map(|l| l.size).sum::<usize>().max(1);
    let extent = |side: usize, slices: usize| wgpu::Extent3d {
        width: side as u32,
        height: side as u32,
        depth_or_array_layers: slices as u32,
    };
    let texture = gpu.create_texture(&wgpu::TextureDescriptor {
        label: Some("luts"),
        size: extent(side, slices),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for lut in luts {
        let mut into = texture.as_image_copy();
        into.origin.z = lut.first_slice as u32;
        gpu.write_texture(
            into,
            bytemuck::cast_slice(&half_float_texels(&lut.samples)),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some((lut.size * RGBA16F_TEXEL_BYTES) as u32),
                rows_per_image: Some(lut.size as u32),
            },
            extent(lut.size, lut.size),
        );
    }
    let bytes = (side * side * slices * RGBA16F_TEXEL_BYTES) as u64;
    (LutVolume::new(texture), bytes)
}

fn half_float_texels(samples: &Blob) -> Vec<[half::f16; 4]> {
    const RGB: usize = 3;
    (0..samples.data.len() / RGB)
        .map(|texel| {
            let channel = |c| half::f16::from_f32(samples.data.get(texel * RGB + c));
            [channel(0), channel(1), channel(2), half::f16::ONE]
        })
        .collect()
}

pub(super) fn engine_constants(gpu: &GpuContext) -> EngineConstants {
    const NOTHING: f32 = 0.0;
    const FULL_COVERAGE: f32 = 1.0;
    const ONE_TEXEL: Size = Size::new(1, 1);
    EngineConstants {
        no_globals: uniform(gpu, &vec![0u8; CoreGlobals::size()]),
        no_rows: Arc::new(upload_atlas(gpu, 1, &vec![[NOTHING; 4]; ATLAS_WIDTH])),
        no_luts: Arc::new(lut_volume(gpu, &[]).0),
        no_data: Arc::new(storage(gpu, bytemuck::cast_slice(&[NOTHING]))),
        no_probe_data: Img::upload_pod(
            gpu,
            ONE_TEXEL,
            wgpu::TextureFormat::R32Float,
            &[NOTHING],
            "no probe data",
        ),
        no_image_under_dabs: Img::upload_pod(
            gpu,
            Size::new(crate::wgsl::DAB_CHUNK as u32, 1),
            crate::wgsl::WORKING,
            &[[NOTHING; 4]; crate::wgsl::DAB_CHUNK],
            "no image under dabs",
        ),
        value_of_each_code: Img::upload_pod(
            gpu,
            Size::new(BlobTexels::CODE_COUNT as u32, 1),
            wgpu::TextureFormat::R32Float,
            &BlobTexels::value_of_each_code(),
            "value of each code",
        ),
        full_coverage: Img::upload_pod(
            gpu,
            ONE_TEXEL,
            wgpu::TextureFormat::R32Float,
            &[FULL_COVERAGE],
            "full coverage",
        ),
        zeros_of_a_pass_that_does_not_run: Img::upload_pod(
            gpu,
            ONE_TEXEL,
            crate::wgsl::WORKING,
            &[[NOTHING; 4]],
            "zeros of a pass that does not run",
        ),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EngineId(u64);

impl EngineId {
    pub(super) fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

pub struct HostDataKey {
    engine: EngineId,
}

impl HostDataKey {
    pub(super) fn of(engine: &Engine) -> Self {
        Self { engine: engine.id }
    }
}

pub struct KeyedEngine {
    pub engine: Engine,
    pub host_data: HostDataKey,
}

impl KeyedEngine {
    pub fn new(gpu: GpuContext, registry: Registry) -> Self {
        let engine = Engine::without_its_key(gpu, registry);
        let host_data = HostDataKey::of(&engine);
        Self { engine, host_data }
    }
}

impl Engine {
    pub fn id(&self) -> EngineId {
        self.id
    }

    fn assert_its_key(&self, key: &HostDataKey) {
        assert_eq!(
            key.engine, self.id,
            "the host-data key of engine {:?} was used on engine {:?}",
            key.engine, self.id
        );
    }

    pub fn set_ml(&self, ml: Option<Arc<dyn crate::host::Ml>>, key: &HostDataKey) {
        self.assert_its_key(key);
        let mut data = self.host_data.lock();
        *data = data.with_ml(ml);
    }

    pub fn set_lens_profiles(
        &self,
        lens_profiles: Option<Arc<dyn crate::host::LensProfiles>>,
        key: &HostDataKey,
    ) {
        self.assert_its_key(key);
        let mut data = self.host_data.lock();
        *data = data.with_lens_profiles(lens_profiles);
    }

    pub fn host_data(&self) -> crate::host::HostData {
        self.host_data.lock().clone()
    }

    pub(crate) fn core_resources(&self, res: &Resources, hold: &Hold) -> CoreRes {
        let k = &self.constants;
        let atlas = match res.atlas_content() {
            None => k.no_rows.clone(),
            Some(content) => {
                self.caches
                    .get_or_make(Key::<AtlasKey>::of_content(content), hold, || {
                        let img = upload_atlas(&self.gpu, res.atlas_rows(), &res.atlas_texels());
                        let bytes = crate::exec::img_bytes(&img);
                        (img, bytes)
                    })
            }
        };
        let luts = match res.lut_content() {
            None => k.no_luts.clone(),
            Some(content) => {
                self.caches
                    .get_or_make(Key::<LutKey>::of_content(content), hold, || {
                        lut_volume(&self.gpu, res.luts())
                    })
            }
        };
        let data = match res.data_content() {
            None => k.no_data.clone(),
            Some(content) => {
                self.caches
                    .get_or_make(Key::<DataKey>::of_content(content), hold, || {
                        let bytes = bytemuck::cast_slice::<f32, u8>(&res.data);
                        (storage(&self.gpu, bytes), bytes.len() as u64)
                    })
            }
        };
        CoreRes { atlas, luts, data }
    }

    pub(super) fn transfer_table(&self, transfer: &TransferFn, hold: &Hold) -> Arc<Img> {
        let content = ("transfer table", transfer).content_hash();
        self.caches
            .get_or_make(Key::<AtlasKey>::of_content(content), hold, || {
                let mut table = Resources::default();
                let tf = transfer.clone();
                table.push_row(content, move |x| {
                    [tf.encode(x as f64) as f32, 0.0, 0.0, 0.0]
                });
                let img = upload_atlas(&self.gpu, table.atlas_rows(), &table.atlas_texels());
                let bytes = crate::exec::img_bytes(&img);
                (img, bytes)
            })
    }

    pub(crate) fn unit(
        &self,
        key: ShaderUnitKey,
        build: impl FnOnce() -> std::result::Result<ShaderUnit, ShaderError>,
    ) -> Result<Arc<EngineUnit>> {
        if let Some(u) = self.units.lock().get(&key) {
            return Ok(u.clone());
        }
        let mut u = build()?;
        u.made_from = key
            .tools()
            .into_iter()
            .filter_map(|id| self.registry().shaders_of(id))
            .collect();
        let u = Arc::new(EngineUnit::new(u));
        self.units.lock().insert(key, u.clone());
        Ok(u)
    }

    pub(crate) fn blob_view(&self, rec: &EditRecord, r: Option<&BlobRef>, hold: &Hold) -> Img {
        let Some(r) = r else {
            return self.zero_tex.clone();
        };
        let Some(content) = rec.blobs().content_of(r) else {
            return self.zero_tex.clone();
        };
        self.caches
            .blob_texture(content, hold, || self.upload_blob(rec, r))
            .map_or_else(|| self.zero_tex.clone(), |img| (*img).clone())
    }

    fn upload_blob(&self, rec: &EditRecord, r: &BlobRef) -> Option<Img> {
        let b = rec.blobs().get(r)?;
        let (format, texels) = blob_texels(b);
        self.blob_uploads.fetch_add(1, Ordering::Relaxed);
        Some(Img::upload_read_only(
            &self.gpu,
            Size::new(b.width, b.height),
            format,
            &texels,
            "blob",
        ))
    }
}
