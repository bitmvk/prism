--!strict
-- Types of Prism's Luau hook API 1 (docs/formats/tool-luau.md), for luau-lsp: completion and
-- type errors while writing a `tool.luau`. The app doesn't read this file. See "Types" in
-- tool-luau.md for how to point luau-lsp at it.
--
-- Positions are in Pt units: fractions of the original photo's long edge, origin at the
-- frame's top left. A point is a `vector`, `vector.create(x, y)`, whose `z` is 0 (the app
-- ignores the `z` it gets back); a colour is `vector.create(r, g, b)`. Vector components
-- are f32. Points and colours are spelt `vector` here rather than given names of their
-- own, because Luau's native code generation only specialises on `vector` annotations it
-- can see: annotate hook arguments with `vector` too.

-- An axis-aligned rectangle: `min` is its top left corner, `max` its bottom right.
export type Rect = { min: vector, max: vector }

-- The camera and lens a photo was taken with, as its file names them (`ctx.lens`).
export type Lens = {
	camera_make: string,
	camera_model: string,
	-- Empty when the file doesn't name the lens (most fixed-lens cameras).
	lens_make: string,
	lens_model: string,
	-- The actual (not 35 mm equivalent) focal length in mm.
	focal_length: number?,
	f_number: number?,
	-- The sensor's crop factor against 35 mm film, when the file implies it.
	crop_factor: number?,
}

-- The lens's vignetting profile from the app's lens database (`ctx.lens_profile`): the
-- falloff `1 + k.x r² + k.y r⁴ + k.z r⁶`, `r` = 1 at the frame's corners.
export type LensProfile = { lens: string, k: vector, imported: boolean }

-- One grid of the file's lens shading gains. Positions are fractions of the source frame's
-- width and height, at pixel centres; gains outside the grid repeat its edge values.
export type GainGrid = {
	-- Columns and rows, `vector.create(columns, rows)`.
	points: vector,
	-- The first (top left) point's position, and the distance between points.
	origin: vector,
	spacing: vector,
	-- `columns × rows` gains, row by row.
	gains: { number },
}

-- The file's lens shading gains (`ctx.shading`): one grid per position in a `period`
-- (`vector.create(w, h)`) of photosites, row-major; `vector.create(2, 2)` is one per
-- Bayer site.
export type Shading = { period: vector, grids: { GainGrid } }

-- The lens correction the develop applies to the photo (`ctx.lens_warp`): per plane (R, G,
-- B), captured radius / corrected radius at equally spaced corrected radii from 0 to 1,
-- linearly interpolated. Radius 1 is the frame corner farthest from `centre`, which is in
-- fractions of the frame's width and height. Green carries the distortion.
export type LensWarp = { centre: vector, ratios: { { number } } }

-- What every hook but `migrate` and `identity` gets about where the tool runs. Read-only.
export type Ctx = {
	-- Render px per source px (1 is full resolution).
	scale: number,
	-- The source photo's size in px, `vector.create(w, h)`.
	source_size: vector,
	-- The tool's input frame in Pt units; `min` is 0, 0.
	frame: Rect,
	-- The camera's as-shot white, nil for files without one.
	as_shot: { kelvin: number, tint: number }?,
	-- The source's lens data, nil when the file has none. Converted on first read.
	lens: Lens?,
	lens_profile: LensProfile?,
	shading: Shading?,
	-- Nil when the develop corrects no distortion or chromatic aberration.
	lens_warp: LensWarp?,
}

-- A 3×3 matrix, row by row (`prism.mat3_mul`, `matrix3` params).
export type Matrix = { { number } }

-- How a handle is drawn: a dot, a line from `at` to a point, an ellipse centred on `at`
-- (`vector.create(rx, ry, angle)`, angle in degrees) or a rectangle.
export type Shape = "point" | { line: vector } | { ellipse: vector } | { rect: Rect }

-- An on-canvas handle the user can drag (`handles`, then `drag` with its `id`).
export type Handle = { id: string, at: vector, shape: Shape }

-- A brush event (`stroke`).
export type StrokeEvent = { phase: "begin" | "move" | "end", at: vector, pressure: number }

-- One point of a stroke.
export type StrokePoint = { at: vector, pressure: number }

-- The value of a `strokes` param: an array of these.
export type Stroke = {
	points: { StrokePoint },
	radius: number,
	hardness: number,
	flow: number,
	erase: boolean,
}

-- What `prism.ml.subject` runs: a subject model (the first installed one by default) at
-- a quality ("best" by default), and whether the app refines its edges.
export type SubjectOptions = { quality: ("fast" | "balanced" | "best")?, model: string?, refine: boolean? }

-- One stop of a `gradient` param.
export type GradientStop = { pos: number, color: vector }

-- An image of `w × h` pixels of 1 to 4 channels: `bake`'s input, and what `prism.blob`
-- and the helpers make. Pixel coordinates are 0-based.
declare extern type Image with
	function size(self): (number, number)
	function channels(self): number
	-- The pixel's channels, `r, g, b, a` for the input.
	function get(self, x: number, y: number): ...number
	-- Exactly one value per channel.
	function set(self, x: number, y: number, ...: number): ()
	-- `for y, row in img:rows()`: each row a copy, little-endian f32 samples with the
	-- channels interleaved (`buffer.readf32(row, (x * channels + c) * 4)`).
	function rows(self): () -> (number?, buffer?)
	-- Writes row `y` from a buffer laid out as `rows` gives it.
	function set_row(self, y: number, row: buffer): ()
end

-- The hooks a `tool.luau` returns, for a tool whose params table is `P`:
-- `local hooks: Hooks<Params> = {}`. Every hook is optional.
export type Hooks<P> = {
	-- Pixels of context the shader reads around each output pixel.
	halo: ((p: P, ctx: Ctx) -> number)?,
	-- Output position to input (`inverse`) and back (`forward`).
	inverse: ((p: P, ctx: Ctx, pt: vector) -> vector)?,
	forward: ((p: P, ctx: Ctx, pt: vector) -> vector)?,
	-- The output frame of an input frame.
	bounds: ((p: P, ctx: Ctx, rect: Rect) -> Rect)?,
	handles: ((p: P, ctx: Ctx) -> { Handle })?,
	-- Changes `p` in place.
	drag: ((p: P, ctx: Ctx, id: string, at: vector) -> ())?,
	-- What to add to the tool's `strokes` param: a new stroke, a point at the end of the
	-- last stroke, or nil. `p` is read-only and lacks the strokes, which the app owns.
	stroke: ((p: P, ctx: Ctx, ev: StrokeEvent) -> (Stroke | StrokePoint)?)?,
	-- Changes `p` in place; `path` is the value the app wrote (`"band.hue"`, `"stops.0"`).
	on_change: ((p: P, ctx: Ctx, path: string) -> ())?,
	-- `p` holds the params saved by tool version `from`, which may not match `P`.
	migrate: ((from: number, p: any) -> P)?,
	identity: ((p: P) -> boolean)?,
	-- The long edge, in px, `bake`'s input should have.
	bake_size: ((p: P, ctx: Ctx) -> number)?,
	-- Images for the tool's `blob` params, by param key.
	bake: ((input: Image, p: P, ctx: Ctx) -> { [string]: Image })?,
	-- A whole-frame statistic for the shaders (`core_probe()`): 1 to 4 numbers, and up to
	-- 65536 more (`core_probe_data(i)`). `img` is the frame under the tool, small, or nil
	-- when `probe_needed` said it isn't needed.
	probe: ((p: P, ctx: Ctx, img: Image?) -> ({ number }, { number }?))?,
	-- Whether `probe` needs `img`; without this hook it always does.
	probe_needed: ((p: P, ctx: Ctx) -> boolean)?,
	-- Which parts of the file's own lens correction the develop applies (a nil field is
	-- false). Only RAW-stage tools.
	lens_warp: ((p: P) -> { distortion: boolean?, chromatic_aberration: boolean? })?,
	-- A short status line for the tool's panel. `probe` is the probe's stat (4 numbers, as
	-- `core_probe()` reads them), nil while it isn't computed (or the tool has none); nil
	-- back is no status, and while the probe is pending the panel keeps its last one.
	status: ((p: P, ctx: Ctx, probe: { number }?) -> string?)?,
	-- The eyedropper on the control `pick` in tool.toml names: `xyz` is the picked colour
	-- as CIE XYZ with a D65 white, `raw` whether the photo is a raw mosaic. The params to
	-- write (`p` is a new table it may change and return), or nil and a message to show.
	pick: ((p: P, ctx: Ctx, xyz: vector, raw: boolean) -> (P?, string?))?,
}

declare prism: {
	-- The API version the package declared (`[luau] api` in tool.toml).
	api: number,
	-- `x` rounded to the nearest f32.
	f32: (x: number) -> number,

	-- Maths, in doubles, matching the app's own.

	-- `a · b`.
	mat3_mul: (a: Matrix, b: Matrix) -> Matrix,
	-- The inverse, or nil when the determinant is below 1e-14.
	mat3_inverse: (m: Matrix) -> Matrix?,
	-- `x` with `a · x = b`, or nil when `a` is singular.
	solve3: (a: Matrix, b: { number }) -> { number }?,
	-- The Bradford adaptation (XYZ to XYZ) from white `from_x, from_y` to `to_x, to_y`.
	bradford: (from_x: number, from_y: number, to_x: number, to_y: number) -> Matrix,
	-- A white named as White Balance names it, as a chromaticity `x, y`.
	cct_to_xy: (kelvin: number, tint: number) -> (number, number),
	-- The inverse: `kelvin, tint`.
	xy_to_cct: (x: number, y: number) -> (number?, number?),

	-- The image functions work only in `probe` and `bake`.

	-- A new image of zeros; `format` is how a returned image is stored ("u8" by default).
	blob: (w: number, h: number, channels: number, format: ("u8" | "f32")?) -> Image,
	-- `img` blurred by a Gaussian of `sigma` px.
	blur: (img: Image, sigma: number) -> Image,
	-- `img` resampled to `w × h`.
	resize: (img: Image, w: number, h: number) -> Image,
	-- Counts of one channel (1-based, or "luma") in `bins` equal bins over 0 to 1.
	histogram: (img: Image, channel: number | "luma", bins: number?) -> { number },
	-- Each channel's minimum over the `(2 radius + 1)²` square around each pixel, cut at the
	-- image's edges; NaN counts as +infinity.
	min_filter: (img: Image, radius: number) -> Image,
	-- Only in `bake`.
	ml: {
		-- The subject's alpha at `img`'s size, or nil and why. With `refine`, the app's own
		-- edge refinement (its two-pass and matting settings) runs too, and the mask comes at
		-- the size the model chose.
		subject: (img: Image, opts: SubjectOptions?) -> (Image?, string?),
		-- `coarse` refined along its edge at `img`'s size, or nil and why.
		matting: (img: Image, coarse: Image, opts: { model: string? }?) -> (Image?, string?),
		-- The installed model ids of a kind.
		models: (kind: "subject" | "matting") -> { string },
		-- The long edge, in px, `subject` wants its input at, or nil when the model isn't
		-- installed. Also in `bake_size`.
		input_size: (opts: SubjectOptions?) -> number?,
	},
}
