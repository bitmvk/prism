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
}

-- How a handle is drawn: a dot, a line from `at` to a point, an ellipse centred on `at`
-- (`vector.create(rx, ry, angle)`, angle in degrees) or a rectangle.
export type Shape = "point" | { line: vector } | { ellipse: vector } | { rect: Rect }

-- An on-canvas handle the user can drag (`handles`, then `drag` with its `id`).
export type Handle = { id: string, at: vector, shape: Shape }

-- A brush event (`stroke`).
export type StrokeEvent = { phase: "begin" | "move" | "end", at: vector, pressure: number }

-- The value of a `strokes` param: an array of these.
export type Stroke = {
	points: { { at: vector, pressure: number } },
	radius: number,
	hardness: number,
	flow: number,
	erase: boolean,
}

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
	-- Changes `p` in place.
	stroke: ((p: P, ctx: Ctx, ev: StrokeEvent) -> ())?,
	-- Changes `p` in place; `path` is the value the app wrote (`"band.hue"`, `"stops.0"`).
	on_change: ((p: P, ctx: Ctx, path: string) -> ())?,
	-- `p` holds the params saved by tool version `from`, which may not match `P`.
	migrate: ((from: number, p: any) -> P)?,
	identity: ((p: P) -> boolean)?,
	-- The long edge, in px, `bake`'s input should have.
	bake_size: ((p: P, ctx: Ctx) -> number)?,
	-- Images for the tool's `blob` params, by param key.
	bake: ((input: Image, p: P, ctx: Ctx) -> { [string]: Image })?,
}

declare prism: {
	-- The API version the package declared (`[luau] api` in tool.toml).
	api: number,
	-- `x` rounded to the nearest f32.
	f32: (x: number) -> number,

	-- The rest works only in `bake`.

	-- A new image of zeros; `format` is how a returned image is stored ("u8" by default).
	blob: (w: number, h: number, channels: number, format: ("u8" | "f32")?) -> Image,
	-- `img` blurred by a Gaussian of `sigma` px.
	blur: (img: Image, sigma: number) -> Image,
	-- `img` resampled to `w × h`.
	resize: (img: Image, w: number, h: number) -> Image,
	-- Counts of one channel (1-based, or "luma") in `bins` equal bins over 0 to 1.
	histogram: (img: Image, channel: number | "luma", bins: number?) -> { number },
	ml: {
		-- The subject's alpha at `img`'s size, or nil and why.
		subject: (img: Image, opts: { quality: ("fast" | "best")?, model: string? }?) -> (Image?, string?),
		-- `coarse` refined along its edge at `img`'s size, or nil and why.
		matting: (img: Image, coarse: Image, opts: { model: string? }?) -> (Image?, string?),
		-- The installed model ids of a kind.
		models: (kind: "subject" | "matting") -> { string },
	},
}
