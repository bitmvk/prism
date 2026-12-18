# Third-party notices

Prism itself is MIT licensed (see `LICENSE`). It includes or uses the following.

## rawler (LGPL-2.1)

Prism's RAW decoding uses [rawler](https://github.com/dnglab/dnglab/tree/main/rawler)
(crate `rawler`), licensed under the GNU Lesser General Public License v2.1. rawler is
statically linked into the Prism app. Prism's complete source code, including the build
scripts needed to rebuild the app against a modified version of rawler, is available at
https://github.com/bitmvk/prism. The rawler source is available from its repository above and
from crates.io; its license text ships with the crate.

## DNG

This product includes DNG technology under license by Adobe.

## Export encoders

- [libjxl](https://github.com/libjxl/libjxl) 0.12 (BSD-3-Clause, with its patent grant in
  `crates/prism-jxl/libjxl/PATENTS`), vendored in `crates/prism-jxl/libjxl` with its
  third-party parts: [highway](https://github.com/google/highway) (Apache-2.0 or
  BSD-3-Clause), [brotli](https://github.com/google/brotli) (MIT) and
  [skcms](https://skia.googlesource.com/skcms) (BSD-3-Clause). Their license texts are kept
  beside their sources.
- [libwebp](https://chromium.googlesource.com/webm/libwebp) (BSD-3-Clause) through the
  `libwebp-sys` crate (MIT).
- [rav1e](https://github.com/xiph/rav1e) (BSD-2-Clause) and `avif-serialize` (BSD-3-Clause)
  for AVIF; the `tiff` crate (MIT) for TIFF.

## Model runtime

- [LiteRT](https://github.com/google-ai-edge/LiteRT) (Apache-2.0), whose prebuilt runtime and GPU
  accelerators ship in the Android and iPad apps.
