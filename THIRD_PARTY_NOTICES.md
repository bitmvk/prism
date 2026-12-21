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
