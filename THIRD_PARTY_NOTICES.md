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

## Built-in LUTs (CC BY-SA 4.0)

The files in `crates/prism-editor/assets/luts` are made from the
[RawTherapee Film Simulation Collection](https://rawpedia.rawtherapee.com/Film_Simulation)
(version 2015-09-20) by Pat David, Pavlov Dmitry and Michael Ezra, licensed under
[Creative Commons Attribution-ShareAlike 4.0](https://creativecommons.org/licenses/by-sa/4.0/).
Prism resampled them to 33 points a side, stored them in its own file format and gave them new
names. They stay under CC BY-SA 4.0; Prism's MIT license does not cover them.

| File | Made from |
|---|---|
| `soft_portrait.lut` | Kodak Portra 400 2 |
| `clean_negative.lut` | Kodak Ektar 100 |
| `everyday_negative.lut` | Fuji Superia 400 2 |
| `classic_slide.lut` | Kodak Kodachrome 64 |
| `saturated_slide.lut` | Fuji Velvia 50 |
| `neutral_slide.lut` | Fuji Provia 100F |
| `grainy_reportage.lut` | Kodak TRI-X 400 2 |
| `soft_gray.lut` | Ilford HP5 2 |
| `fine_gray.lut` | Fuji Neopan Acros 100 |
| `teal_orange.lut` | TealOrange |
| `bleach_bypass.lut` | BleachBypass2 |
| `late_sunset.lut` | LateSunset |

The film names are trademarks of their owners and only say which stock each file was made to
resemble. Their owners have no part in Prism and do not endorse it.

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

## Code that follows the `image`, `tiff`, `png` and `fdeflate` crates

The parallel JPEG, TIFF and PNG writers must produce the same bytes as these crates, so parts
of them are adapted from the crates' sources. All four are used under the MIT licence.

From `image` 0.25.10:

- `crates/prism-core/src/export/jpeg.rs` (`ycbcr`, `quantise` and the zigzag order) follows
  `src/codecs/jpeg/encoder.rs`.
- `crates/prism-core/src/export/jpeg/entropy.rs` (`push_block`, `push_coefficient`, and the bit
  writing, byte stuffing and padding) follows `src/codecs/jpeg/encoder.rs`.
- `crates/prism-core/src/export/jpeg/dct.rs` follows `src/codecs/jpeg/transform.rs`, which is
  itself a port of IJG code (see the next section).

From `tiff` 0.11.3:

- `crates/prism-core/src/export/deflated_strips.rs` (the tags and their order, the strip size,
  and predicting and compressing a strip) follows `src/encoder/mod.rs`.

From `png` 0.18.1:

- `crates/prism-core/src/export/png.rs` (the image data chunk and falling back to stored
  blocks) follows `src/encoder.rs`.
- `crates/prism-core/src/export/png/filter.rs` (the row filters, choosing one for each row and
  the Paeth predictor) follows `src/filter/mod.rs` and `src/filter/paeth.rs`.

From `fdeflate` 0.3.7:

- `crates/prism-core/src/export/png/deflate.rs` (the block header, the code lengths, writing
  literals and zero runs, and stored blocks) follows `src/compress.rs` and `src/tables.rs`.

The licence of `image` and of `fdeflate` (by The image-rs Developers), from their
`LICENSE-MIT` files:

```text
MIT License

Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

The licence of `png`, from its `LICENSE-MIT`:

```text
Copyright (c) 2015 nwin

Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

The licence of `tiff`, from its `LICENSE`:

```text
MIT License

Copyright (c) 2018 PistonDevelopers

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Independent JPEG Group

This software is based in part on the work of the Independent JPEG Group.

`crates/prism-core/src/export/jpeg/dct.rs` is a Rust port of the forward DCT in `jfdctint.c`
from the Independent JPEG Group's libjpeg 9a, by way of the port in the `image` crate
(MIT or Apache-2.0). Changes from those sources: the code is restructured into shared helper
functions, its comments are removed, and one rounding constant of the column pass is named for
what it is. The arithmetic is that of the `image` crate. The IJG's conditions, unaltered:

> In plain English:
>
> 1. We don't promise that this software works.  (But if you find any bugs,
>    please let us know!)
> 2. You can use this software for whatever you want.  You don't have to pay us.
> 3. You may not pretend that you wrote this software.  If you use it in a
>    program, you must acknowledge somewhere in your documentation that
>    you've used the IJG code.
>
> In legalese:
>
> The authors make NO WARRANTY or representation, either express or implied,
> with respect to this software, its quality, accuracy, merchantability, or
> fitness for a particular purpose.  This software is provided "AS IS", and you,
> its user, assume the entire risk as to its quality and accuracy.
>
> This software is copyright (C) 1991-2014, Thomas G. Lane, Guido Vollbeding.
> All Rights Reserved except as specified below.
>
> Permission is hereby granted to use, copy, modify, and distribute this
> software (or portions thereof) for any purpose, without fee, subject to these
> conditions:
> (1) If any part of the source code for this software is distributed, then this
> README file must be included, with this copyright and no-warranty notice
> unaltered; and any additions, deletions, or changes to the original files
> must be clearly indicated in accompanying documentation.
> (2) If only executable code is distributed, then the accompanying
> documentation must state that "this software is based in part on the work of
> the Independent JPEG Group".
> (3) Permission for use of this software is granted only if the user accepts
> full responsibility for any undesirable consequences; the authors accept
> NO LIABILITY for damages of any kind.
>
> These conditions apply to any software derived from or based on the IJG code,
> not just to the unmodified library.  If you use our work, you ought to
> acknowledge us.
>
> Permission is NOT granted for the use of any IJG author's name or company name
> in advertising or publicity relating to this software or products derived from
> it.  This software may be referred to only as "the Independent JPEG Group's
> software".
>
> We specifically permit and encourage the use of this software as the basis of
> commercial products, provided that all warranty or liability claims are
> assumed by the product vendor.
