# Tool hooks in Luau, API 1

A tool package can carry `tool.luau`, a [Luau](https://luau.org) script with the tool's CPU
hooks: on-canvas handles and drags, brush strokes, geometry maps, linked values, upgrades of
params saved by older versions, `probe`, a whole-frame statistic for the shaders, and
`bake`, which computes images once (a subject mask) for the shaders to read. Per-pixel
rendering stays in WGSL ([tool-shaders.md](tool-shaders.md)). Only `probe` and `bake` see
pixels.

Code: `crates/prism-luau/src/lib.rs` (VM, limits, hooks, errors), `values.rs` (value
conversion), `bake.rs` (images, helpers, `prism.ml`) and `maths.rs` (the maths
primitives). Tests: `crates/prism-luau/src/tests.rs`, `crates/prism-tools/tests/luau_*.rs`,
and in the editor `crates/prism-editor/src/bakes_tests.rs`. Example tools:
[`docs/examples/spotlight`](../examples/spotlight) (handles, drag, migrate) and
[`docs/examples/subject-vignette`](../examples/subject-vignette) (a bake with `prism.ml`).
Every built-in tool with hooks has a `tool.luau` too (`crates/prism-tools/tools/*/tool.luau`),
such as White Balance (`on_change`, `migrate`, `pick`), the radial mask (handles, drag),
Presence (`halo`, `probe`), Lens Corrections (`probe`, `status`), Geometry (the maps, the
crop box, linked values) and the AI mask (`bake` with `prism.ml`).

## Declaring it

`tool.toml` names the hook API the script is written against:

```toml
[luau]
api = 1
```

The table is required exactly when the package has a `tool.luau`. This app runs API 1
(`LUAU_API` in `crates/prism-core/src/package.rs`). A package naming another version doesn't
install, and a tool source's index lists it as "Needs a newer Prism". The index repeats the
version as `requires.luau`, and install refuses a package whose index entry says otherwise.
Packages with `tool.luau` need package format 2 (`requires.package`).

Adding a hook, a `ctx` field or a `prism` function keeps the version. Changing or removing
anything needs a new one.

## The file

The script returns a table of hooks. A key that isn't a hook below, or a value that isn't a
function, fails the load, and the package isn't installed.

```lua
local hooks = {}

function hooks.handles(p, ctx)
  return { { id = "center", at = p.center, shape = "point" } }
end

function hooks.drag(p, ctx, id, at)
  if id == "center" then p.center = at end
end

return hooks
```

### Types

[`prism.d.luau`](prism.d.luau) declares the API's types for
[luau-lsp](https://github.com/JohnnyMorganz/luau-lsp): `prism`, `Ctx`, `Rect`, `Handle`,
`Shape`, `StrokeEvent`, `Stroke`, `GradientStop`, `Lens`, `LensProfile`, `Shading`,
`GainGrid`, `Matrix`, `Image` and `Hooks<P>`, the table of hook signatures for a tool whose
params table is `P`. Give luau-lsp the file as a
definitions file and pick the standard platform (not Roblox). In VS Code's settings:

```json
{
  "luau-lsp.platform.type": "standard",
  "luau-lsp.types.definitionFiles": { "@prism": "path/to/prism.d.luau" }
}
```

On the command line: `luau-lsp analyze --platform standard --definitions
@prism=path/to/prism.d.luau tool.luau`. Then type your params once and annotate the
hooks:

```lua
--!strict
type Params = { center: vector, radius: number }

local hooks: Hooks<Params> = {}

function hooks.drag(p: Params, ctx: Ctx, id: string, at: vector)
  if id == "center" then p.center = at / ctx.frame.max end
end

return hooks
```

The app compiles the annotations but doesn't type-check them. They still pay at run time:
native code specialises on arguments annotated `vector`, `number` or a table type, so write
`vector` rather than an alias for points and colours. It checks those arguments when a
function is entered, and runs the whole function interpreted (about 2× slower) if one
doesn't match. So annotate only what the value really is. The compiler knows the types in
`prism.d.luau` (`Ctx` and the others are tables, `Image` is userdata). Both example tools
are annotated this way.

## Hooks

| Hook | Signature | When it fails |
|---|---|---|
| `halo` | `(p, ctx) -> integer` | 0 |
| `inverse`, `forward` | `(p, ctx, pt) -> pt` | the point unchanged |
| `bounds` | `(p, ctx, rect) -> rect` | the rect unchanged |
| `handles` | `(p, ctx) -> {handle}` | no handles |
| `drag` | `(p, ctx, id, pt)`, changes `p` | `p` unchanged |
| `stroke` | `(p, ctx, ev) -> stroke or point or nil` | nothing added |
| `on_change` | `(p, ctx, path)`, changes `p` | `p` unchanged |
| `migrate` | `(from, p) -> p` | the instance is skipped |
| `identity` | `(p) -> boolean` | false |
| `bake_size` | `(p, ctx) -> integer` | full resolution |
| `bake` | `(input, p, ctx) -> {name = image}` | the bake fails, see [bake](#bake) |
| `probe` | `(p, ctx, img) -> stat, data` | stat 0, 0, 0, 0 and no data |
| `probe_needed` | `(p, ctx) -> boolean` | true |
| `lens_warp` | `(p) -> {distortion, chromatic_aberration}` | neither applied |
| `status` | `(p, ctx, probe) -> string?` | no status |
| `pick` | `(p, ctx, xyz, raw) -> (p?, string?)` | nothing written, no message |

- `halo`: pixels of context the shader reads around each output pixel. Set it in `tool.toml`
  (`halo = …`) or here, not both.
- `inverse` maps an output position to the input, `forward` the other way (geometry tools).
  `bounds` gives the output frame of an input frame.
- `drag` gets the `id` of the handle being dragged and where it is now.
- `stroke` paints the tool's `strokes` param (a tool with `stroke` has exactly one, at the
  top level). It gets `ev = {phase = "begin" | "move" | "end", at = pt, pressure}` and
  returns what to add: a stroke (`{points, radius, hardness, flow, erase}`) starts a new
  one, a point (`{at = pt, pressure}`) goes on the end of the last stroke, nil adds
  nothing. The app keeps the strokes: `p` is read-only and lacks them, so a move costs the
  same however much is painted.

  ```lua
  function hooks.stroke(p, ctx, ev)
    local point = { at = ev.at, pressure = ev.pressure }
    if ev.phase == "begin" then
      return { points = { point }, radius = p.size, hardness = 1, flow = 1, erase = false }
    elseif ev.phase == "move" then
      return point
    end
    return nil
  end
  ```
- `on_change` runs once after the app writes one value, at `path` (`"band.hue"`,
  `"stops.0"`, 0-based list indices). Its write to `path` itself is dropped. It may run
  for 100 ms ([Limits](#the-sandbox)), longer than the per-frame hooks.
- `migrate` gets the params saved with tool version `from` and returns them for the current
  version. It is the only hook whose failure has a lasting effect: the instance keeps its
  saved params and the editor skips it, like a missing tool, so old params never reach the
  shader.
- `identity` says the params leave the pixels unchanged though they aren't the defaults.
- `bake_size` is the long edge a bake wants its input at; the input is never larger than
  the full resolution. Its `ctx` is the whole source at scale 1, not the tool's place in the
  stack.
- `bake` is described in its own section below.
- `probe` computes a whole-frame statistic for the shaders, see [probe](#probe).
  `probe_needed` comes only with it.
- `lens_warp` is for RAW-stage tools: which parts of the lens correction the file carries
  the develop applies, `{distortion = boolean, chromatic_aberration = boolean}` (a missing
  field is false). RAW Vignette's switches work this way.
- `status` is a short line of text for the tool's panel, such as where a correction comes
  from (Lens Corrections: "Camera data", "Lens profile: …", "Estimated"). `probe` is the
  `stat` of the tool's [probe](#probe) result, 4 numbers as `core_probe()` reads them
  (missing ones 0), read-only; not its `data`. It is nil while the probe isn't computed,
  and for a tool without one. Return nil for no status. While the probe is
  pending, a nil keeps the panel's last line ("…" when there is none), so a status that
  depends on the probe can wait for it. The app asks again when the edit or the probe
  changes. For now only the RAW panel shows it (Lens Corrections' Vignetting row).
- `pick` is described in its own section below.

## Values

Positions are in Pt units: fractions of the original photo's long edge, origin at the
frame's top left.

Points, colours and the other short runs of numbers are Luau
[`vector`](https://luau.org/library#vector-library)s. A vector is a value, like a number:
making one allocates nothing, `==` compares components, and arithmetic works per component
(`p.center * ctx.frame.max`). Make one with `vector.create(x, y)` (`z` is 0) or
`vector.create(x, y, z)`, and read it with `.x`, `.y`, `.z`.

- `pt` is `vector.create(x, y)`. Its `z` is 0 coming in, and ignored going back, so
  `at / ctx.frame.max` (whose `z` is 0 / 0) is a fine point.
- `rect` is `{min = pt, max = pt}`, its top left and bottom right corners.
- `ctx` is `{scale, source_size = vector.create(w, h), frame = rect, as_shot = {kelvin, tint}
  or nil}`, plus the lens data below. `frame` is the tool's input frame (`frame.min` is
  0, 0). `ctx` is read-only.
- A handle is `{id, at = pt, shape}`. `shape` is `"point"`, `{line = pt}` (a line from `at`
  to `pt`), `{ellipse = vector.create(rx, ry, angle)}` (centred on `at`, angle in degrees)
  or `{rect = rect}`.

`p` is a plain table keyed by param `key`:

| Param kind | In Luau |
|---|---|
| `float`, `int` | number |
| `bool` | boolean |
| `enum` | the option's key, `"as_shot"` |
| `text` | string |
| `color` | `vector.create(r, g, b)` |
| `point`, `rect` | `pt`, `rect` |
| `range` | `vector.create(lo, hi, feather)` |
| `wheel` | `vector.create(hue, sat, lum)` |
| `curve` | array of `pt` |
| `gradient` | array of `{pos, color = vector.create(r, g, b)}` |
| `matrix3` | 3 rows of 3 numbers |
| `strokes` | array of `{points = {{at = pt, pressure}}, radius, hardness, flow, erase}` |
| `blob`, `lut3d` | the blob's name or nil, read-only |
| `struct` | a table of its fields |
| `list` | an array of its items |

An enum option's key is its `key` in `tool.toml`, else its label in snake_case
(`"As Shot"` is `as_shot`). A `matrix3`'s numbers and `as_shot` stay plain numbers: they
are doubles in the app, and a vector would round them to f32.

In `drag` and `on_change`, `p` is a new table the hook changes in place
(`migrate` changes and returns its own). In every other hook `p` is read-only, nested
tables included, and the app may hand the same table to later calls, updated: don't keep
it, and copy what you want to change. Changes to a read-only `p` raise an error.

Afterwards the app checks the changed table against the params in `tool.toml`:

- an unknown key or field fails the call;
- a value of the wrong type fails the call (a table where a vector belongs too), and so
  does a fractional `int`, NaN or infinity;
- `float` and `int` values out of range are clamped, as a slider would;
- a key or field set to nil takes its default;
- a blob or LUT param can't change.

`migrate` returns the table, checked the same way. Its `p` holds the old version's values,
so keys the new version dropped must be set to nil. Old values convert by their own type;
an enum the new version doesn't have under that key arrives as its 0-based index.

### Lens data

`ctx` also has the source's lens data, each nil when the file has none. Each is converted
the first time a hook reads it, so a hook that doesn't read them doesn't pay for them.

- `ctx.lens`: `{camera_make, camera_model, lens_make, lens_model, focal_length, f_number,
  crop_factor}`, the camera and lens as the file names them. `lens_make` and `lens_model`
  are empty when the file doesn't name the lens; `focal_length` (actual, in mm),
  `f_number` and `crop_factor` (against 35 mm film) are nil when it doesn't say.
- `ctx.lens_profile`: `{lens, k = vector.create(k1, k2, k3), imported}`, the vignetting
  profile of the lens from the app's lens database (lensfun's, plus profiles the user
  imported, `imported` then true): the falloff `1 + k1 r² + k2 r⁴ + k3 r⁶`, `r` = 1 at the
  frame's corners. Nil when the database has no profile for the camera and lens. The
  lookup doesn't count toward the hook's time limit.
- `ctx.shading`: `{period = vector.create(w, h), grids}`, the lens shading gains the file
  carries (a DNG `GainMap`, a maker note table). `grids` has one grid per position in a
  `w × h` pattern of photosites, row-major (`vector.create(2, 2)`: one per Bayer site).
  Each grid is `{points = vector.create(columns, rows), origin = pt, spacing = pt, gains}`:
  `gains` is an array of `columns × rows` numbers, row by row, at positions `origin +
  (i, j) * spacing` in fractions of the source frame's width and height (pixel centres).
- `ctx.lens_warp`: `{centre = vector.create(x, y), ratios = {red, green, blue}}`, the
  distortion and chromatic aberration correction the develop applies to the photo (the
  parts the RAW tools' `lens_warp` turned on). Each plane is an array of captured radius /
  corrected radius at equally spaced corrected radii from 0 to 1, linearly interpolated;
  radius 1 is the frame corner farthest from `centre`, which is in fractions of the
  frame's width and height. Green carries the distortion. Corrected position `q` shows
  captured image when `centre + (q - centre) * green(r)` lands inside the frame; Geometry
  reads it to keep its crop off the blank edges.

### Numbers

Luau numbers are doubles. Params, `ctx` and points are f32 in the app. Numbers reach the
script as the double nearest their shortest decimal form: a slider at 0.1 reads `0.1`, so
`p.amount == 0.1` holds. Written back, numbers round to f32.

A vector's components are f32, and arithmetic on vectors is f32 arithmetic. A component
read out is that f32 as a double: a colour's red at 0.1 reads 0.10000000149011612, so
compare it with `prism.f32(0.1)` or with a tolerance, not with `0.1`.

`prism.f32(x)` rounds `x` to the nearest f32. Rounding after each `+ - * /` gives exactly
what f32 arithmetic gives, which matters when a result lands on an integer edge before
`math.ceil` or `math.floor`. `6 * 0.33333334` is 2.0000000400 as a double but exactly 2 in
f32. The built-in tools' scripts use it to match the Rust hooks they replaced on every
input (Presence's `halo` in `crates/prism-tools/tools/presence/tool.luau`).

### Maths

Small functions of the app's own maths, in doubles, so a hook gets exactly the app's
answers. A matrix is 3 rows of 3 numbers, `{{a, b, c}, {d, e, f}, {g, h, i}}` (like a
`matrix3` param); a chromaticity is two numbers `x, y`. A wrong shape or a number that
isn't finite raises an error.

| Function | Returns |
|---|---|
| `prism.mat3_mul(a, b)` | the product `a · b` |
| `prism.mat3_inverse(m)` | the inverse, or nil when the determinant is below 1e-14 |
| `prism.solve3(a, b)` | `x` (3 numbers) with `a · x = b`, or nil when `a` is singular (a pivot below 1e-12) |
| `prism.bradford(from_x, from_y, to_x, to_y)` | the Bradford adaptation (XYZ to XYZ) from one white to the other; `y` must be above 0 |
| `prism.cct_to_xy(kelvin, tint)` | `x, y` of a white named as White Balance names it: kelvin (clamped to 1667 to 50000) and Lightroom's tint (positive toward green) |
| `prism.xy_to_cct(x, y)` | the inverse, `kelvin, tint` |

## bake

`bake` runs on a worker thread (`Engine::bake`), one bake at a time, and its result is
frozen in the edit (saved with it) until the next bake: the photo below changing doesn't
rerun it. When the app bakes is up to `tool.toml`:

```toml
bake = "manual"            # or "auto", the default
bake_params = ["radius"]   # the params the bake reads; all of them when absent
```

- `"auto"` (the default): the tool bakes once it is added, and again whenever a param the
  bake reads changes: when the finger lifts off a slider, or after it holds still for 0.4 s
  mid-drag. A change while a bake runs cancels it. These bakes take no undo step of their
  own: undo brings back the params with the bake they had.
- `"manual"`: the tool's panel has a Bake button, and says "Not baked yet" or "Settings
  changed since the last bake" when it needs one. Each bake is an undo step. Pick it for a
  slow bake.

`bake_params` lists the top-level param keys whose change makes the bake stale: a change
anywhere inside a listed `struct` or `list` counts, and changes to the others neither bake
again nor show "Settings changed". Without it the app can't tell what the bake reads, so
every param counts. `bake_params = []` says the bake reads no params, only the image (the
subject-vignette example). Each key must be a param of the tool, listed once.

Both keys are refused on a tool without a `bake` hook. While a bake runs the panel shows its
progress, timed against the same tool's last bake on the device. Until the first bake,
every `blob` param is unset: the shader sees `p.<key> == 0u` and `blob_<key>` reads 0
everywhere, so render something sensible for that case. The same rules apply to built-in
tools whose bake is in Rust (AI mask layers are `"manual"` with `bake_params = ["model",
"quality"]`, and have their own Make mask panel).

```lua
function hooks.bake_size(p, ctx) return 1024 end

function hooks.bake(input, p, ctx)
  local mask, why = prism.ml.subject(input)
  if not mask then error(why) end
  local w, h = mask:size()
  return { subject = prism.blur(mask, math.max(w, h) / 200) }
end
```

- `input` is the image under the tool (what the tool would get as its input), in the
  working space's linear RGBA, rendered with its long edge near `bake_size`.
- `ctx` is the tool's context at that render (`scale` is the input's px per source px).
- It returns a table `{key = image}`. Each key must be a `blob` param of the tool, and each
  image becomes that param's value: the shaders read it as `blob_<key>`, stretched over the
  whole frame (`core_sample_frame`). Images can be any size; params not in the table keep
  their value. A key that isn't a `blob` param, or a value that isn't an image, fails the
  bake.
- A failing bake (an error, a time-out, a bad result) changes nothing: the tool keeps its
  last good bake, and its panel shows the message with Bake (Bake again for an auto tool,
  which doesn't retry the same params by itself). Bake failures don't count toward the 5 errors that turn a tool's hooks off,
  but a tool whose hooks are off doesn't bake either.

### Images

An image is `w × h` pixels of 1 to 4 channels, each a number. The input has 4 (r, g, b, a).
Pixel coordinates are 0-based: `x` in `0 .. w - 1`, `y` in `0 .. h - 1`, top row first.

| Method | |
|---|---|
| `img:size()` | `w, h` |
| `img:channels()` | 1 to 4 |
| `img:get(x, y)` | the pixel's channels, `r, g, b, a` for the input |
| `img:set(x, y, ...)` | sets the pixel; give exactly one value per channel |
| `img:rows()` | iterator: `for y, row in img:rows() do … end`, each `row` a `buffer` copy of the row, little-endian f32 samples with channels interleaved: channel `c` (0-based) of pixel `x` is `buffer.readf32(row, (x * channels + c) * 4)` |
| `img:set_row(y, row)` | writes a whole row from a buffer laid out like `rows`' |

Images work in `probe` and `bake`. `get` and `set` cost a call per pixel, and Luau runs some tens of millions of simple
operations a second, so a per-pixel loop over a 1024 px image takes about a second. Use the
helpers below for whole-image work, `rows`/`set_row` for your own loops, and `bake_size`
to keep the input small.

### Helpers

They run in the app's code, and their time doesn't count toward the 30 s limit.

| Function | Returns |
|---|---|
| `prism.blob(w, h, channels, format?)` | a new image of zeros, `w` and `h` up to 16384, `channels` 1 to 4. `format` is how a returned image is stored: `"u8"` (default: values 0 to 1, clamped and stored in steps of 1/255, a quarter of the size; right for masks) or `"f32"` (any value) |
| `prism.blur(img, sigma)` | `img` blurred by a Gaussian of `sigma` px (three box blurs, the same cost at any `sigma`), edges clamped |
| `prism.resize(img, w, h)` | `img` resampled to `w × h`: bilinear when enlarging, averaged when shrinking |
| `prism.histogram(img, channel, bins?)` | an array of `bins` (default 256, up to 4096) counts of equal bins over 0 to 1; values outside land in the end bins. `channel` is a 1-based channel number, or `"luma"` (working-space luminance) for an image of 3 or 4 channels |
| `prism.min_filter(img, radius)` | each channel's minimum over the `(2 radius + 1)²` square around each pixel, cut at the image's edges (a dark channel); NaN counts as +infinity. `radius` 0 to 16384 |

`blur`, `resize` and `min_filter` return a new image with `img`'s channels and format. The input's format
is `"f32"`; ML masks are `"u8"`.

### `prism.ml`

The app's AI mask models, the ones the user installed in the masks settings. Calls work at
the task level, not on tensors:

- `prism.ml.subject(img, {quality = "fast" | "balanced" | "best", model = id, refine =
  boolean})` returns the subject's alpha: a 1-channel `"u8"` image at `img`'s size, 1 on
  the subject. `img` must have 4 channels. `quality` picks the model's input size (default
  `"best"`). Without `model` it runs the model chosen in settings (else the first
  installed). Without `refine` it is one pass of the model. With `refine = true` the app
  refines it as AI masks do, by their settings (a second pass over the subject, matting
  along its edge), and the mask comes at the size the refinement made, not `img`'s.
- `prism.ml.input_size({quality, model, refine})` is the long edge, in px, `subject` wants
  its input at with those options (larger with `refine`, for the second pass and
  matting), or nil when the model isn't installed. It works in `bake_size` too, to ask for
  that input.
- `prism.ml.matting(img, coarse, {model = id})` refines `coarse` (a 1-channel image of any
  size, such as `subject`'s) along its edge at `img`'s resolution, tile by tile, as the
  masks' edge refinement does, and returns it at `img`'s size. Without `model` it runs the
  matting file chosen in settings. When `img` is smaller than every installed file's tiles,
  it returns `coarse` resampled to `img`'s size.
- `prism.ml.models(kind)` lists the installed ids of `kind`, `"subject"` or `"matting"`.

`subject` and `matting` return `nil, message` when they can't run: `"no subject model
installed"` / `"no matting model installed"`, a `model` that isn't installed, or a model
that failed. The tool decides what then; the example fails the bake with the message.
Bad arguments raise an error.

`prism.blob` and the helpers work in `probe` and `bake`, `prism.ml` only in `bake`
(`models` and `input_size` in `bake_size` too); elsewhere they raise "… is only available
in …".

### Limits

`bake` runs in a VM of its own, a second copy of your script loaded on the first bake, so
it doesn't hold up the other hooks. Top-level state isn't shared between the two.

- 30 s of Luau time. Time inside the helpers and `prism.ml` doesn't count.
- A bake the app no longer wants (superseded or cancelled) stops at its next Luau
  instruction, and a model call it is in stops too.
- 64 MB for the VM's own memory (tables, strings, row buffers).
- 512 MB for images (4 bytes a sample), besides the input. Images you drop are freed when
  Luau collects them; when the budget runs out the app collects first, then fails the call.
  A 4096 × 3072 RGBA `"f32"` image takes 192 MB.

## probe

`probe` computes one statistic of the whole frame, which every tile's shader then reads, so
it is the same across tiles (Presence's Dehaze reads the haze colour this way).

```lua
function hooks.probe_needed(p, ctx) return p.strength ~= 0 end

-- The brightest red in the frame.
function hooks.probe(p, ctx, img)
  if not img then return { 0 } end
  local w = img:size()
  local peak = 0
  for _, row in img:rows() do
    for x = 0, w - 1 do
      peak = math.max(peak, buffer.readf32(row, x * 16))
    end
  end
  return { peak }
end
```

- `img` is the frame under the tool (what the tool would get as its input), small: at most
  128 px on its long edge, in the working space's linear RGBA. Its methods are the
  image's ([Images](#images), under bake).
- `probe_needed` says whether `probe` needs `img` for these params. When it returns false
  the app doesn't render the frame and `probe` gets nil. Without `probe_needed`, `img` is
  always rendered.
- `probe` returns `stat`, an array of 1 to 4 numbers (missing ones are 0), which the
  shaders read as `core_probe()`, and optionally `data`, an array of up to 65536 numbers,
  which they read as `core_probe_data(i)` (`core_probe_len()` of them). Numbers round to
  f32 as they are: an infinity or NaN reaches the shader as one.
- The app runs it before rendering, once per change of the frame under the tool or of the
  params `probe` reads, and keeps the result. `probe_params = ["key", ...]` in `tool.toml`
  lists the top-level params it reads (each a param of the tool, listed once; refused
  without a `probe` hook); without it every param counts. `probe_params = []` says it reads
  none (Presence's, whose `probe_needed` alone reads Dehaze). `probe_needed`'s answer is
  checked on every change, whatever the list says.
- It runs in the same VMs as the other hooks, with a longer limit: 100 ms, and 16 MB for
  images. `prism.blob` and the helpers work in it ([Helpers](#helpers)): use them, or
  `rows`/`set_row`, for whole-image work. A 128 × 128 frame is 16384 pixels.
- `p` and `ctx` are read-only, as for `halo`. `ctx` describes the frame at probe size.
- A failing `probe` counts as no probe: stat 0, 0, 0, 0 and no data.

## pick

`pick` is the tool's eyedropper. `tool.toml` names the control its button sits on:

```toml
pick = "temperature"   # a param, or a field of a struct param ("band.hue")
```

The key and the hook come together: either one alone fails the install. The path must name
a param or a field of a struct param (not a path through a `list`). The button shows on a
`float`, `color` or `range` control, in place of that control's own eyedropper.

While the button is armed, one finger on the photo moves a sample point; lifting it picks
the colour of what the tool's instance gets as its input there (averaged over a few
pixels), and calls the hook:

```lua
function hooks.pick(p, ctx, xyz, raw)
  if xyz.y < 0.004 then return nil, "Too dark to pick" end
  p.exposure = math.log(0.18 / xyz.y, 2)
  return p
end
```

- `xyz` is the colour as CIE XYZ with a D65 white (`vector.create(X, Y, Z)`): the working
  space's linear RGB converted, adapted with Bradford when that space's white isn't D65.
- `raw` is whether the photo is a raw mosaic (a camera raw file), whose channels don't clip
  the way a JPEG's do.
- `p` is a new table the hook may change and return, as in `drag`.
- It returns the params to write, or nil and an optional message, which the app shows to
  the user as it is ("Too dark to pick"). Returned params are checked as `migrate`'s are
  ([Values](#values)).
- The app writes each top-level param that differs from the instance's value, in
  `tool.toml` order, as edits of their own: `on_change` runs after each, and later ones
  are compared with what the earlier writes left. The whole pick is one undo step.

White Balance's neutral pick is one (`crates/prism-tools/tools/white_balance/tool.luau`).

## The sandbox

Each package has its own Luau VMs, so tools can't see each other.

- Libraries: `math`, `string`, `table`, `bit32`, `buffer`, `vector`.
- Base functions: `assert`, `error`, `getmetatable`, `setmetatable`, `ipairs`, `pairs`,
  `next`, `pcall`, `xpcall`, `rawequal`, `rawget`, `rawset`, `rawlen`, `select`,
  `tonumber`, `tostring`, `type`, `typeof`, `unpack`, `_G`, `_VERSION`.
- `prism`: `prism.api` (the API version the package declared), `prism.f32`, the
  [maths](#maths) and the image functions (`prism.blob`, `prism.blur`, `prism.resize`,
  `prism.histogram`, `prism.min_filter`, `prism.ml`).
- Nothing else: no `io`, `os`, `require`, `loadstring`, `debug`, `collectgarbage`,
  `coroutine`, `print`. Globals and libraries are read-only.

Limits:

- 16 MB of memory per VM.
- 20 ms per hook call (`status` and `pick` included), and for the script's top level when
  it loads. A hook still running then is stopped.
- `probe` and `on_change` have 100 ms: they run once per change, not per frame drawn.
  `bake` has larger ones (see [probe](#probe) and [bake](#limits)).

Hooks run on the app's render and UI threads, so keep them small. Each thread calls them
in a VM of its own, made on its first call: up to 4 VMs per tool, each running your
script's top level once. So top-level `local` state belongs to one VM: calls from another
thread don't see it, and every VM is rebuilt whenever the app reloads its tools. Use it for
constants and caches, not for state calls must share.

Scripts are compiled with optimisation (inlining included; errors still name your line)
and run as native code on x86-64 and arm64, where the system allows it; elsewhere they are
interpreted, with the same results.

## Errors

A hook that errors, runs out of time or memory, or returns a value of the wrong shape counts
as absent for that call (the table above says what that means). An error raised by a
`prism` function names the line that called it (`tool.luau:3: width must be …`). Caught
with `pcall`, such an error is an object: use `tostring(e)` for its text. The first error
of each tool in a session shows as a message, `Spotlight: tool.luau:12: attempt to index
nil`.
After 5 errors the tool's hooks are off until the app restarts. A failing `migrate` also
skips its instance, as above.

## Built-in tools

Every built-in gets its hooks from its `tool.luau`, like any other tool, whether compiled in
or downloaded as a package. What only the app can do stays in its code and reaches the
scripts through `ctx` and `prism`: the lens database and the file's shading and lens
correction (`ctx.lens_profile`, `ctx.shading`, `ctx.lens_warp`), the AI mask models and
their refinement (`prism.ml`). The scripts match the Rust hooks they replaced, held to
them by `crates/prism-tools/src/conformance.rs` (`docs/plans/luau-builtins.md`).
