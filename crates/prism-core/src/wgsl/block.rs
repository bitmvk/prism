use super::{WTy, round_up};
use crate::geom::Mat3;

pub(crate) trait GpuField {
    fn ty() -> WTy;
    fn put(&self, buf: &mut [u8], off: usize);
}

fn put_bytes(buf: &mut [u8], off: usize, bytes: &[u8]) {
    buf[off..off + bytes.len()].copy_from_slice(bytes);
}

macro_rules! scalar_field {
    ($($rust:ty => $wgsl:ident),* $(,)?) => {
        $(impl GpuField for $rust {
            fn ty() -> WTy {
                WTy::$wgsl
            }
            fn put(&self, buf: &mut [u8], off: usize) {
                put_bytes(buf, off, bytemuck::bytes_of(self));
            }
        })*
    };
}

scalar_field! {
    f32 => F32,
    u32 => U32,
    i32 => I32,
    [f32; 2] => Vec2,
    [i32; 2] => Vec2i,
    [u32; 2] => Vec2u,
    [f32; 3] => Vec3,
    [f32; 4] => Vec4,
    [u32; 4] => Vec4u,
}

impl GpuField for Mat3 {
    fn ty() -> WTy {
        WTy::Mat3
    }
    fn put(&self, buf: &mut [u8], off: usize) {
        put_bytes(buf, off, bytemuck::cast_slice(&self.to_wgsl()));
    }
}

impl<B: GpuBlock> GpuField for B {
    fn ty() -> WTy {
        <B as GpuBlock>::ty()
    }
    fn put(&self, buf: &mut [u8], off: usize) {
        self.write(&mut buf[off..off + B::size()], B::offsets());
    }
}

#[derive(Clone, Copy)]
pub(crate) struct UniformArray<T, const N: usize>(pub(crate) [T; N]);

impl<T: GpuField, const N: usize> GpuField for UniformArray<T, N> {
    fn ty() -> WTy {
        WTy::Array(Box::new(T::ty()), N)
    }
    fn put(&self, buf: &mut [u8], off: usize) {
        let stride = Self::ty().array_stride();
        for (i, v) in self.0.iter().enumerate() {
            v.put(buf, off + i * stride);
        }
    }
}

const UNIFORM_BUFFER_SIZE_MULTIPLE: usize = 16;

pub(crate) struct BlockLayout {
    offsets: Vec<usize>,
    size: usize,
}

pub(crate) trait GpuBlock {
    const WGSL_NAME: &'static str;
    fn fields() -> Vec<(&'static str, WTy)>;
    fn write(&self, buf: &mut [u8], offsets: &[usize]);
    fn layout() -> &'static BlockLayout;

    fn laid_out() -> BlockLayout {
        let mut off = 0;
        let offsets = Self::fields()
            .iter()
            .map(|(_, t)| {
                let at = round_up(off, t.align());
                off = at + t.size();
                at
            })
            .collect();
        BlockLayout {
            offsets,
            size: Self::ty().top_level_size(),
        }
    }

    fn ty() -> WTy {
        WTy::Struct(
            Self::WGSL_NAME.into(),
            Self::fields()
                .into_iter()
                .map(|(n, t)| (n.to_string(), t))
                .collect(),
        )
    }

    fn offsets() -> &'static [usize] {
        &Self::layout().offsets
    }

    fn size() -> usize {
        Self::layout().size
    }

    fn padded_size() -> usize {
        round_up(Self::size(), UNIFORM_BUFFER_SIZE_MULTIPLE)
    }

    fn bytes(&self) -> Vec<u8> {
        let mut buf = vec![0u8; Self::padded_size()];
        self.write(&mut buf, Self::offsets());
        buf
    }

    fn bytes_into<'b>(&self, zeroed: &'b mut [u8]) -> &'b [u8] {
        let padded = Self::padded_size();
        assert!(
            zeroed.len() >= padded,
            "{} needs {padded} bytes, not {}",
            Self::WGSL_NAME,
            zeroed.len()
        );
        let block = &mut zeroed[..padded];
        self.write(block, Self::offsets());
        block
    }

    fn decl() -> String {
        let members: String = Self::fields()
            .iter()
            .map(|(n, t)| format!("    {n}: {},\n", t.name()))
            .collect();
        format!("struct {} {{\n{members}}}\n", Self::WGSL_NAME)
    }

    fn uniform_decl(group: u32, binding: u32, var: &str) -> String {
        format!(
            "{}@group({group}) @binding({binding}) var<uniform> {var}: {};\n",
            Self::decl(),
            Self::WGSL_NAME
        )
    }
}

macro_rules! gpu_block {
    ($vis:vis struct $name:ident as $wgsl:literal { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Clone, Copy)]
        $vis struct $name {
            $(pub(crate) $field: $ty,)*
        }

        impl $crate::wgsl::block::GpuBlock for $name {
            const WGSL_NAME: &'static str = $wgsl;

            fn fields() -> Vec<(&'static str, $crate::wgsl::WTy)> {
                vec![$((stringify!($field), <$ty as $crate::wgsl::block::GpuField>::ty())),*]
            }

            fn layout() -> &'static $crate::wgsl::block::BlockLayout {
                static LAYOUT: std::sync::OnceLock<$crate::wgsl::block::BlockLayout> =
                    std::sync::OnceLock::new();
                LAYOUT.get_or_init(<Self as $crate::wgsl::block::GpuBlock>::laid_out)
            }

            fn write(&self, buf: &mut [u8], offsets: &[usize]) {
                let mut at = offsets.iter();
                $($crate::wgsl::block::GpuField::put(
                    &self.$field,
                    buf,
                    *at.next().expect("one offset per field"),
                );)*
            }
        }
    };
}

pub(crate) use gpu_block;

pub(crate) trait WgslEnum: Copy + 'static {
    const ALL: &'static [Self];
    fn wgsl_name(self) -> &'static str;
    fn code(self) -> u32;
}

pub(crate) fn wgsl_consts<E: WgslEnum>() -> String {
    E::ALL
        .iter()
        .map(|v| format!("const {}: u32 = {}u;\n", v.wgsl_name(), v.code()))
        .collect()
}

#[cfg(test)]
pub(crate) fn naga_layout(src: &str, name: &str) -> (usize, Vec<usize>) {
    let module = super::parse(src).unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut layouter = naga::proc::Layouter::default();
    layouter
        .update(module.to_ctx())
        .expect("a parsed module lays out");
    let (handle, ty) = module
        .types
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("the shader declares `{name}`"));
    let naga::TypeInner::Struct { members, span } = &ty.inner else {
        panic!("`{name}` is a struct");
    };
    assert_eq!(
        layouter[handle].size, *span,
        "naga agrees with itself on `{name}`"
    );
    (
        *span as usize,
        members.iter().map(|m| m.offset as usize).collect(),
    )
}

#[cfg(test)]
pub(crate) fn assert_matches_naga<B: GpuBlock>(src: &str) {
    let (size, offsets) = naga_layout(src, B::WGSL_NAME);
    assert_eq!(B::offsets(), offsets, "field offsets of `{}`", B::WGSL_NAME);
    assert_eq!(B::size(), size, "size of `{}`", B::WGSL_NAME);
}
