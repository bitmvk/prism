# Lensfun vignetting extract

`vignetting.lf.z` is derived from the [lensfun](https://github.com/lensfun/lensfun) lens
database (`data/db/*.xml`, revision in `SOURCE`). It keeps only camera mounts and crop
factors and the lenses' `pa` vignetting calibrations, re-encoded compactly; the format is
described in `scripts/gen-lensfun.py`, which regenerates it.

The lensfun database is © the lensfun contributors and is licensed under the
[Creative Commons Attribution-ShareAlike 3.0 license](https://creativecommons.org/licenses/by-sa/3.0/)
(CC BY-SA 3.0). This extract is a modified version of that database and is distributed under
the same license. Changes: other calibration types (distortion, TCA, crop), translations and
comments were removed, each lens' focal range is stored as lensfun derives it (from its
`<focal>` element, else its name and all its calibrations), and numbers were re-encoded
(vignetting coefficients rounded to 4 decimals).

The generator script and the lookups in `src/lensfun.rs` follow the behaviour of lensfun's
library (focal range guessing, vignetting interpolation) but contain no copied code.
