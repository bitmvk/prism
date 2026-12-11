--!strict
-- builtin.geometry's hooks: the point maps the renderer and the app use (`inverse`,
-- `forward`, `bounds`), the crop box handles, the linked values of its two levels
-- (`on_change`) and the upgrade of old params (`migrate`).
--
-- Two levels share one instance. `crop.*` is "Crop & Rotate"; `geometry.*` is the full
-- transform the renderer reads (inverse.wgsl). Level-1 controls write the level-2 values
-- they stand for through `on_change`: Straighten *is* `geometry.rotate`, and Constrain crop
-- keeps `geometry.scale` at the smallest zoom that leaves no uncovered (white) output.
--
-- Forward order (input -> output): distortion -> vertical/horizontal keystone -> rotate ->
-- aspect -> scale -> offset -> rotate 90° -> flip -> crop.
--
-- The app computed all of this in Rust (f32) before, and its Crop & Rotate view still reads
-- the same maths there (prism-tools' `geometry_crop_view` and friends). The conformance
-- tests (crates/prism-tools/src/conformance.rs) hold this file to the Rust hooks' answers:
-- each f32 step is rounded (`r32`) in Rust's order, and the Guided Upright solve runs in
-- doubles like Rust's.

type Guide = { start: vector, ["end"]: vector, enabled: boolean }
type Crop = {
	rect: Rect,
	aspect: string,
	orientation: string,
	straighten: number,
	rotate90: string,
	flip_h: boolean,
	flip_v: boolean,
}
type Transform = {
	distortion: number,
	vertical: number,
	horizontal: number,
	rotate: number,
	aspect: number,
	scale: number,
	offset_x: number,
	offset_y: number,
	constrain: boolean,
	scale_manual: boolean,
	guides: { Guide },
	guide_vertical: number,
	guide_horizontal: number,
	guide_rotate: number,
}
type Params = { crop: Crop, geometry: Transform }

local hooks: Hooks<Params> = {}

-- `x` rounded to the nearest f32 (a vector's components are f32): `prism.f32` without the
-- call into the app, for the maps that run per point.
local function r32(x: number): number
	return vector.create(x, 0, 0).x
end

local PERSP_MAX_DEG = 22
-- The keystone focal length in frame-long-edge units when the lens is unknown.
local PERSP_FOCAL = 1
-- Lens focal limits, in step with prism-core's globals and inverse.wgsl.
local FILM_DIAGONAL_MM = r32(43.266615)
local LENS_FOCAL_MAX = 1000
local FOCAL_MIN, FOCAL_MAX = r32(0.05), 50
local DISTORT_MAX_K = 0.25
-- Where a position with no input maps (the core fills it white).
local OUTSIDE = vector.create(-1e6, -1e6)
-- `geometry.scale`'s range, in percent, and the visible sliders' ranges (as in tool.toml).
local SCALE_MIN, SCALE_MAX = 50, 400
local VERTICAL_RANGE, HORIZONTAL_RANGE, ROTATE_RANGE = 100, 100, 45
-- The most guides Guided Upright reads, hidden ones included (prism-tools' `GUIDE_MAX`: the
-- app never shows or adds more).
local GUIDE_MAX = 4
-- Rust's f32 `to_radians` factor.
local RAD = r32(r32(math.pi) / 180)
local MIN_POSITIVE = 1.1754943508222875e-38

-- The enums' options by key, as their 0-based indices.
local ASPECTS = { original = 0, free = 1, ["1_1"] = 2, ["4_5"] = 3, ["5_7"] = 4, ["3_4"] = 5, ["2_3"] = 6, ["9_16"] = 7 }
local ASPECT_KEYS = { "original", "free", "1_1", "4_5", "5_7", "3_4", "2_3", "9_16" }
local ORIENTATIONS = { auto = 0, landscape = 1, portrait = 2 }
local ORIENTATION_KEYS = { "auto", "landscape", "portrait" }
local TURNS = { ["0"] = 0, ["90"] = 1, ["180"] = 2, ["270"] = 3 }
local TURN_KEYS = { "0", "90", "180", "270" }
local ASPECT_FREE = 1

-- An enum's index: from its key, or from an old record's saved index that no schema could
-- name when it loaded (`{ unresolved_enum_index = n }`).
local function index_of(v: any, keys: { [string]: number }): number?
	if type(v) == "table" and type(v.unresolved_enum_index) == "number" then
		return v.unresolved_enum_index
	end
	return if type(v) == "string" then keys[v] else nil
end

-- Sine and cosine of `degrees`, as Rust's f32 `to_radians().sin_cos()`.
local function sin_cos(degrees: number): (number, number)
	local a = r32(degrees * RAD)
	return r32(math.sin(a)), r32(math.cos(a))
end

-- ── the transform's values ──────────────────────────────────────────

-- What the maps read of the params, as f32s, and the keystone focal length (from the lens,
-- not a param).
type Geom = {
	crop_min: vector,
	crop_max: vector,
	crop_aspect: number,
	orientation: number,
	rotate90: number,
	flip_h: boolean,
	flip_v: boolean,
	distortion: number,
	vertical: number,
	horizontal: number,
	rotate: number,
	aspect: number,
	scale: number,
	offset_x: number,
	offset_y: number,
	scale_manual: boolean,
	guide_vertical: number,
	guide_horizontal: number,
	guide_rotate: number,
	focal: number,
}

local function float(t: any, key: string, default: number): number
	local v = if t then t[key] else nil
	return if type(v) == "number" then r32(v) else default
end

local function bool(t: any, key: string, default: boolean): boolean
	local v = if t then t[key] else nil
	return if type(v) == "boolean" then v else default
end

-- The values the maps need for `p`, with keystone focal length `focal`.
local function geom_with(p: any, focal: number): Geom
	local crop, geo = p.crop, p.geometry
	local rect = if crop and type(crop.rect) == "table" then crop.rect else nil
	return {
		crop_min = if rect then rect.min else vector.create(0, 0),
		crop_max = if rect then rect.max else vector.create(100, 100),
		crop_aspect = (if crop then index_of(crop.aspect, ASPECTS) else nil) or 0,
		orientation = (if crop then index_of(crop.orientation, ORIENTATIONS) else nil) or 0,
		rotate90 = ((if crop then index_of(crop.rotate90, TURNS) else nil) or 0) % 4,
		flip_h = bool(crop, "flip_h", false),
		flip_v = bool(crop, "flip_v", false),
		distortion = float(geo, "distortion", 0),
		vertical = float(geo, "vertical", 0),
		horizontal = float(geo, "horizontal", 0),
		rotate = float(geo, "rotate", 0),
		aspect = float(geo, "aspect", 0),
		scale = float(geo, "scale", 100),
		offset_x = float(geo, "offset_x", 0),
		offset_y = float(geo, "offset_y", 0),
		scale_manual = bool(geo, "scale_manual", false),
		guide_vertical = float(geo, "guide_vertical", 0),
		guide_horizontal = float(geo, "guide_horizontal", 0),
		guide_rotate = float(geo, "guide_rotate", 0),
		focal = focal,
	}
end

-- The input frame's size, `vector.create(w, h)`.
local function frame_of(r: Rect): vector
	return r.max - r.min
end

-- The keystone focal length in frame-long-edge units, from the source's lens metadata, or
-- PERSP_FOCAL when the file lacks a focal length or crop factor. The core hands the shader
-- the same value (`core_globals.lens_focal`). Assumes the input frame has the sensor's
-- aspect (the full photo, not an earlier crop).
local function lens_focal(ctx: Ctx, frame: vector): number
	local lens = ctx.lens
	if not lens or not lens.focal_length or not lens.crop_factor then
		return PERSP_FOCAL
	end
	local mm, crop = r32(lens.focal_length), r32(lens.crop_factor)
	if not (mm > 0 and crop > 0 and mm < math.huge and crop < math.huge) then
		return PERSP_FOCAL
	end
	-- 43.27 mm is the 35 mm film diagonal; divided by the crop factor it is the sensor's.
	local of_diagonal = math.min(r32(mm / r32(FILM_DIAGONAL_MM / crop)), LENS_FOCAL_MAX)
	local w, h = frame.x, frame.y
	local focal = r32(r32(of_diagonal * r32(math.sqrt(w * w + h * h))) / math.max(w, h, r32(1e-6)))
	if focal - focal == 0 then
		return math.clamp(focal, FOCAL_MIN, FOCAL_MAX)
	end
	return PERSP_FOCAL
end

-- The values for `p` on the photo `ctx` describes.
local function geom(p: any, ctx: Ctx): Geom
	return geom_with(p, lens_focal(ctx, frame_of(ctx.frame_pt)))
end

-- The render values: the sliders plus the Guided Upright solution, kept in range.
local function total_vertical(g: Geom): number
	return math.clamp(r32(g.vertical + g.guide_vertical), -VERTICAL_RANGE, VERTICAL_RANGE)
end

local function total_horizontal(g: Geom): number
	return math.clamp(r32(g.horizontal + g.guide_horizontal), -HORIZONTAL_RANGE, HORIZONTAL_RANGE)
end

local function total_rotate(g: Geom): number
	return math.clamp(r32(g.rotate + g.guide_rotate), -ROTATE_RANGE, ROTATE_RANGE)
end

-- Every transform slider but Scale at its default (fitting ignores Scale).
local function warp_is_identity(g: Geom): boolean
	return g.distortion == 0
		and total_vertical(g) == 0
		and total_horizontal(g) == 0
		and total_rotate(g) == 0
		and g.aspect == 0
		and g.offset_x == 0
		and g.offset_y == 0
end

local function transform_is_identity(g: Geom): boolean
	return warp_is_identity(g) and g.scale == 100
end

-- The frame the crop rect lives in: the input frame, turned by `rotate90`.
local function pre_crop_frame(g: Geom, frame: vector): vector
	return if g.rotate90 % 2 == 1 then vector.create(frame.y, frame.x) else frame
end

-- ── crop ────────────────────────────────────────────────────────────

-- Width / height of the aspect preset (nil for Free): the ratio `r` turned to max(r, 1/r)
-- for Landscape or min(r, 1/r) for Portrait; Auto follows `pre`.
local function target_aspect(aspect: number, orientation: number, pre: vector): number?
	if aspect == ASPECT_FREE then
		return nil
	end
	local r
	if aspect == 2 then
		r = 1
	elseif aspect == 3 then
		r = r32(4 / 5)
	elseif aspect == 4 then
		r = r32(5 / 7)
	elseif aspect == 5 then
		r = r32(3 / 4)
	elseif aspect == 6 then
		r = r32(2 / 3)
	elseif aspect == 7 then
		r = r32(9 / 16)
	else
		r = r32(pre.x / math.max(pre.y, r32(1e-6)))
	end
	local landscape = if orientation == 1 then true elseif orientation == 2 then false else pre.x >= pre.y
	local inv = r32(1 / r)
	return if landscape then math.max(r, inv) else math.min(r, inv)
end

-- A number, or `fallback` when it isn't finite.
local function finite_or(v: number, fallback: number): number
	return if v - v == 0 then v else fallback
end

-- The crop rect after its aspect preset, in the pre-crop frame `pre`: the stored rect
-- inside the frame, shrunk about its centre to the preset's aspect.
local function effective_crop(g: Geom, pre: vector): Rect
	local lo = vector.create(
		math.clamp(finite_or(g.crop_min.x, 0), 0, pre.x),
		math.clamp(finite_or(g.crop_min.y, 0), 0, pre.y)
	)
	local hi = vector.create(
		math.clamp(finite_or(g.crop_max.x, pre.x), lo.x, pre.x),
		math.clamp(finite_or(g.crop_max.y, pre.y), lo.y, pre.y)
	)
	local sw, sh = math.max(r32(hi.x - lo.x), r32(1e-4)), math.max(r32(hi.y - lo.y), r32(1e-4))
	local ar = target_aspect(g.crop_aspect, g.orientation, pre)
	if not ar then
		return { min = lo, max = vector.create(lo.x + sw, lo.y + sh) }
	end
	local cur = r32(sw / sh)
	if math.abs(r32(cur - ar)) <= r32(r32(1e-5) * math.max(ar, 1)) then
		return { min = lo, max = vector.create(lo.x + sw, lo.y + sh) }
	end
	local cx, cy = r32(r32(lo.x + hi.x) * 0.5), r32(r32(lo.y + hi.y) * 0.5)
	local fw, fh
	if cur > ar then
		fw, fh = r32(sh * ar), sh
	else
		fw, fh = sw, r32(sw / ar)
	end
	local hw, hh = r32(fw * 0.5), r32(fh * 0.5)
	return { min = vector.create(cx - hw, cy - hh), max = vector.create(cx + hw, cy + hh) }
end

local function fwd_rotate90(p: vector, frame: vector, turns: number): vector
	if turns == 1 then
		return vector.create(frame.y - p.y, p.x)
	elseif turns == 2 then
		return vector.create(frame.x - p.x, frame.y - p.y)
	elseif turns == 3 then
		return vector.create(p.y, frame.x - p.x)
	end
	return p
end

local function inv_rotate90(q: vector, frame: vector, turns: number): vector
	if turns == 1 then
		return vector.create(q.y, frame.y - q.x)
	elseif turns == 2 then
		return vector.create(frame.x - q.x, frame.y - q.y)
	elseif turns == 3 then
		return vector.create(frame.x - q.y, q.x)
	end
	return q
end

-- ── the centred transform ───────────────────────────────────────────

-- What the centred transform needs of `g` on a `frame`, worked out once: the maps run per
-- point (Constrain's fit and the Guided Upright solve thousands of times a call), and the
-- sines and the crop don't change between points. Every value is the f32 the per-point
-- code would compute.
type Warp = {
	identity: boolean,
	cx: number,
	cy: number,
	-- The frame's long edge: centred units are `(p - centre) / d`.
	d: number,
	distortion: boolean,
	-- Distortion's `k` and the squared half-diagonal in centred units (r = 1 at the
	-- corners); the monotone branch's end `r_max` and the radius it maps to, `ri_max`.
	k: number,
	half_diag2: number,
	r_max: number,
	ri_max: number,
	k3: number,
	keystone: boolean,
	focal: number,
	sa: number,
	ca: number,
	sb: number,
	cb: number,
	-- The inverse keystone's `sb / (f cb)`, `sa / (f ca cb)` and `sa sb / (ca cb)`.
	tx: number,
	ty: number,
	t: number,
	rotate: boolean,
	sr: number,
	cr: number,
	-- Sine and cosine of minus the rotation, for the inverse.
	isr: number,
	icr: number,
	-- `2^(aspect / 200)`, the scale, and the offsets in centred units.
	a: number,
	sc: number,
	ox: number,
	oy: number,
}

local function warp_of(g: Geom, frame: vector): Warp
	local d = math.max(frame.x, frame.y)
	local w = {
		identity = transform_is_identity(g),
		cx = frame.x * 0.5,
		cy = frame.y * 0.5,
		d = d,
		distortion = g.distortion ~= 0,
		k = 0,
		half_diag2 = 1,
		r_max = math.huge,
		ri_max = math.huge,
		k3 = 0,
		keystone = false,
		focal = g.focal,
		sa = 0,
		ca = 1,
		sb = 0,
		cb = 1,
		tx = 0,
		ty = 0,
		t = 0,
		rotate = false,
		sr = 0,
		cr = 1,
		isr = 0,
		icr = 1,
		a = r32(2 ^ r32(g.aspect / 200)),
		sc = math.max(r32(g.scale / 100), r32(1e-4)),
		ox = r32(g.offset_x / 200),
		oy = r32(g.offset_y / 200),
	}
	if w.distortion then
		local k = r32(r32(-g.distortion / 100) * DISTORT_MAX_K)
		w.k = k
		w.half_diag2 = r32(r32(r32(r32(frame.x * frame.x) + r32(frame.y * frame.y)) * 0.25) / r32(d * d))
		w.k3 = r32(3 * k)
		if k < 0 then
			local r_max = r32(math.sqrt(r32(1 / r32(-3 * k))))
			w.r_max = r_max
			w.ri_max = r32(r_max * r32(1 + r32(r32(k * r_max) * r_max)))
		end
	end
	local vertical, horizontal = total_vertical(g), total_horizontal(g)
	if vertical ~= 0 or horizontal ~= 0 then
		local sa, ca = sin_cos(r32(r32(vertical / 100) * PERSP_MAX_DEG))
		local sb, cb = sin_cos(r32(r32(horizontal / 100) * PERSP_MAX_DEG))
		local f = g.focal
		w.keystone = true
		w.sa, w.ca, w.sb, w.cb = sa, ca, sb, cb
		w.tx = r32(sb / r32(f * cb))
		w.ty = r32(sa / r32(r32(f * ca) * cb))
		w.t = r32(r32(sa * sb) / r32(ca * cb))
	end
	local rotate = total_rotate(g)
	if rotate ~= 0 then
		w.rotate = true
		w.sr, w.cr = sin_cos(rotate)
		w.isr, w.icr = sin_cos(-rotate)
	end
	return w
end

-- Input -> output of the centred transform: distortion, keystone, rotate, aspect, scale,
-- offset.
local function fwd_transform(p: vector, w: Warp): vector
	if w.identity then
		return p
	end
	local d = w.d
	local ux, uy = r32(r32(p.x - w.cx) / d), r32(r32(p.y - w.cy) / d)

	if w.distortion then
		-- Solve r_o (1 + k r_o²) = r_i (normalised radii) on the monotone branch.
		local k, r_max = w.k, w.r_max
		local ri = r32(math.sqrt(r32(r32(r32(ux * ux) + r32(uy * uy)) / w.half_diag2)))
		if ri > 0 then
			if k < 0 and ri >= w.ri_max then
				return OUTSIDE
			end
			local r = math.min(ri, r_max)
			local k3 = w.k3
			for _ = 1, 32 do
				local f = r32(r32(r * r32(1 + r32(r32(k * r) * r))) - ri)
				local df = r32(1 + r32(r32(k3 * r) * r))
				local nxt = math.clamp(r32(r - r32(f / math.max(df, r32(1e-6)))), 0, r_max)
				if math.abs(r32(nxt - r)) <= r32(r32(1e-7) * math.max(r, 1)) then
					r = nxt
					break
				end
				r = nxt
			end
			local s = r32(r / ri)
			ux, uy = r32(ux * s), r32(uy * s)
		end
	end

	if w.keystone then
		local sa, ca, sb, cb = w.sa, w.ca, w.sb, w.cb
		local h = r32(1 + r32(r32(r32(sb * ux) + r32(r32(sa * cb) * uy)) / w.focal))
		if h <= r32(1e-5) then
			return OUTSIDE
		end
		ux, uy = r32(r32(r32(cb * ux) - r32(r32(sa * sb) * uy)) / h), r32(r32(ca * uy) / h)
	end

	if w.rotate then
		local sr, cr = w.sr, w.cr
		ux, uy = r32(r32(ux * cr) - r32(uy * sr)), r32(r32(ux * sr) + r32(uy * cr))
	end

	ux = r32(r32(r32(ux * w.a) * w.sc) + w.ox)
	uy = r32(r32(r32(uy / w.a) * w.sc) + w.oy)
	return vector.create(w.cx + r32(ux * d), w.cy + r32(uy * d))
end

-- The first inverse stages (offset, scale, aspect, rotate, keystone): output position ->
-- centred units just before distortion is undone, or nil past the keystone horizon. Every
-- stage is affine or a homography, so a straight output edge stays straight.
local function inv_to_distortion(q: vector, w: Warp): vector?
	local d = w.d
	local ux, uy = r32(r32(q.x - w.cx) / d), r32(r32(q.y - w.cy) / d)
	ux = r32(r32(ux - w.ox) / w.sc)
	uy = r32(r32(uy - w.oy) / w.sc)
	ux, uy = r32(ux / w.a), r32(uy * w.a)
	if w.rotate then
		local sr, cr = w.isr, w.icr
		ux, uy = r32(r32(ux * cr) - r32(uy * sr)), r32(r32(ux * sr) + r32(uy * cr))
	end
	if w.keystone then
		local h = r32(r32(1 - r32(w.tx * ux)) - r32(w.ty * uy))
		if h <= r32(1e-5) then
			return nil
		end
		ux, uy = r32(r32(r32(ux / w.cb) + r32(w.t * uy)) / h), r32(r32(uy / w.ca) / h)
	end
	return vector.create(ux, uy)
end

-- The last inverse stage: undo distortion for centred `u`, giving the input position.
local function undistort(u: vector, w: Warp): vector
	local ux, uy = u.x, u.y
	if w.distortion then
		local k = w.k
		local r2 = r32(r32(r32(ux * ux) + r32(uy * uy)) / w.half_diag2)
		if k < 0 and r32(r2 * r32(-3 * k)) >= 1 then
			return OUTSIDE
		end
		local s = r32(1 + r32(k * r2))
		ux, uy = r32(ux * s), r32(uy * s)
	end
	return vector.create(w.cx + r32(ux * w.d), w.cy + r32(uy * w.d))
end

-- Output -> input of the centred transform: the exact reverse of `fwd_transform`.
local function inv_transform(q: vector, w: Warp): vector
	if w.identity then
		return q
	end
	local u = inv_to_distortion(q, w)
	return if u then undistort(u, w) else OUTSIDE
end

-- The whole map of `g` on input frame `frame`: the centred transform, then rotate 90°,
-- the flips and the crop (`crop_min`, the effective crop's corner, in the pre-crop frame
-- `pre`).
type Map = {
	warp: Warp,
	frame: vector,
	pre: vector,
	crop: Rect,
	turns: number,
	flip_h: boolean,
	flip_v: boolean,
}

local function map_of(g: Geom, frame: vector): Map
	local pre = pre_crop_frame(g, frame)
	return {
		warp = warp_of(g, frame),
		frame = frame,
		pre = pre,
		crop = effective_crop(g, pre),
		turns = g.rotate90,
		flip_h = g.flip_h,
		flip_v = g.flip_v,
	}
end

-- Output -> the position the centred transform produced: undoes crop, flips and rotate 90°.
local function uncrop(m: Map, out: vector): vector
	local q = out + m.crop.min
	if m.flip_h then
		q = vector.create(m.pre.x - q.x, q.y)
	end
	if m.flip_v then
		q = vector.create(q.x, m.pre.y - q.y)
	end
	return inv_rotate90(q, m.frame, m.turns)
end

-- Output -> input.
local function inverse_map(m: Map, out: vector): vector
	return inv_transform(uncrop(m, out), m.warp)
end

-- Input -> output.
local function forward_map(m: Map, at: vector): vector
	local q = fwd_rotate90(fwd_transform(at, m.warp), m.frame, m.turns)
	if m.flip_h then
		q = vector.create(m.pre.x - q.x, q.y)
	end
	if m.flip_v then
		q = vector.create(q.x, m.pre.y - q.y)
	end
	return q - m.crop.min
end

-- ── Constrain crop ──────────────────────────────────────────────────

-- Whether corrected position `p` of a `size` frame shows captured image under the
-- develop's lens warp `warp` (`ctx.lens_warp`): its green plane maps inside the frame, as
-- the develop shader tests it.
local function warp_covers(warp: any, size: vector, p: vector): boolean
	local c = vector.create(warp.centre.x * size.x, warp.centre.y * size.y)
	local d = p - c
	local mx, my = math.max(c.x, r32(size.x - c.x)), math.max(c.y, r32(size.y - c.y))
	local m = math.max(r32(math.sqrt(r32(r32(mx * mx) + r32(my * my)))), MIN_POSITIVE)
	local r = r32(r32(math.sqrt(r32(r32(d.x * d.x) + r32(d.y * d.y)))) / m)
	local t = warp.ratios[2]
	local n = #t
	local k
	if n < 2 then
		k = if n == 1 then r32(t[1]) else 1
	else
		local x = r32(math.clamp(r, 0, 1) * (n - 1))
		local i = math.min(if x == x then math.floor(x) else 0, n - 2)
		local a, b = r32(t[i + 1]), r32(t[i + 2])
		k = r32(a + r32(r32(b - a) * r32(x - i)))
	end
	local q = vector.create(c.x + r32(d.x * k), c.y + r32(d.y * k))
	return q.x >= 0 and q.y >= 0 and q.x <= size.x and q.y <= size.y
end

-- Whether every sampled border point of the cropped output maps back inside the input
-- (with a lens warp, inside what the lens captured too). Samples the effective crop, the
-- pixels the output shows.
local function covers_crop(g: Geom, frame: vector, warp: any): boolean
	-- 32 steps per edge plus the corners: under positive distortion an edge can bulge past
	-- the input between sparse samples.
	local N = 32
	local m = map_of(g, frame)
	local crop = m.crop
	local w, h = r32(crop.max.x - crop.min.x), r32(crop.max.y - crop.min.y)
	local tol = r32(r32(1e-5) * math.max(frame.x, frame.y))
	local max_x, max_y = r32(frame.x + tol), r32(frame.y + tol)
	local function inside(q: vector): boolean
		return q.x >= -tol and q.y >= -tol and q.x <= max_x and q.y <= max_y and (not warp or warp_covers(warp, frame, q))
	end
	local corners = { vector.create(0, 0), vector.create(w, 0), vector.create(w, h), vector.create(0, h) }
	-- Without distortion the map is affine or a homography: the four mapped corners bound
	-- the whole mapped crop. A lens warp's blank edges are curved, so it always walks.
	if g.distortion == 0 and not warp then
		for _, c in corners do
			if not inside(inverse_map(m, c)) then
				return false
			end
		end
		return true
	end
	for e = 1, 4 do
		local a, b = corners[e], corners[e % 4 + 1]
		local ab = b - a
		for i = 0, N do
			local t = r32(i / N)
			if not inside(inverse_map(m, vector.create(a.x + r32(t * ab.x), a.y + r32(t * ab.y)))) then
				return false
			end
		end
		-- Distortion bows an edge most where it crosses the distortion axes, which can fall
		-- between samples. Up to the distortion stage the edge is a straight segment in
		-- centred units, so its crossings are exact.
		local ua = inv_to_distortion(uncrop(m, a), m.warp)
		local ub = inv_to_distortion(uncrop(m, b), m.warp)
		if ua and ub then
			for axis = 1, 2 do
				local pa, pb = if axis == 1 then ua.x else ua.y, if axis == 1 then ub.x else ub.y
				if (pa > 0) ~= (pb > 0) and pa ~= pb then
					local t = r32(pa / r32(pa - pb))
					local cross = vector.create(ua.x + r32(t * r32(ub.x - ua.x)), ua.y + r32(t * r32(ub.y - ua.y)))
					if not inside(undistort(cross, m.warp)) then
						return false
					end
				end
			end
		end
	end
	return true
end

-- Constrain crop: the smallest Scale (percent, 0.01 steps) at or above 100 % at which the
-- transformed image covers the effective crop, and whether it does: at 400 % the crop can
-- still be uncovered for extreme transforms.
local function fit_scale(p: any, ctx: Ctx): (number, boolean)
	local frame = frame_of(ctx.frame_pt)
	local g = geom(p, ctx)
	local warp = ctx.lens_warp
	if warp_is_identity(g) and not warp then
		return 100, true
	end
	local function covers(pct: number): boolean
		local t = table.clone(g)
		t.scale = pct
		return covers_crop(t, frame, warp)
	end
	if covers(100) then
		return 100, true
	end
	if not covers(SCALE_MAX) then
		return SCALE_MAX, false
	end
	-- Coverage only grows with scale above 100 %: seed the bracket from the current value,
	-- so a drag that changed the crop slightly converges in a couple of steps.
	local lo, hi = 100, SCALE_MAX
	local current = math.clamp(g.scale, lo, hi)
	if current > lo and current < hi then
		if covers(current) then
			hi = current
		else
			lo = current
		end
	end
	for _ = 1, 16 do
		local mid = r32(r32(lo + hi) * 0.5)
		if covers(mid) then
			hi = mid
		else
			lo = mid
		end
	end
	return math.clamp(r32(math.ceil(r32(hi * 100)) / 100), 100, SCALE_MAX), true
end

-- ── Guided Upright ──────────────────────────────────────────────────

-- The well-formed guides in `geometry.guides`, at most GUIDE_MAX, each with whether it is
-- shown.
local function stored_guides(p: any): { { start: vector, stop: vector, enabled: boolean } }
	local out = {}
	local list = p.geometry and p.geometry.guides
	if type(list) ~= "table" then
		return out
	end
	for _, v in list do
		if #out == GUIDE_MAX then
			break
		end
		if type(v) == "table" and typeof(v.start) == "vector" and typeof(v["end"]) == "vector" then
			table.insert(out, { start = v.start, stop = v["end"], enabled = v.enabled ~= false })
		end
	end
	return out
end

local function residual(w: Warp, guide: { start: vector, stop: vector }, vertical: boolean): number
	local a, b = fwd_transform(guide.start, w), fwd_transform(guide.stop, w)
	if a == OUTSIDE or b == OUTSIDE then
		return 1
	end
	local dx, dy = r32(b.x - a.x), r32(b.y - a.y)
	local len = math.max(r32(math.sqrt(dx * dx + dy * dy)), r32(1e-6))
	return r32((if vertical then dx else dy) / len)
end

-- The three hidden offsets (vertical, horizontal, rotate) that make every guide vertical
-- or horizontal (whichever it is closer to) in the transform's own frame: one guide solves
-- rotation only, two or more also the keystone axes their guides call for.
-- Levenberg–Marquardt from zero with forward-difference Jacobians, clamped to the sliders'
-- ranges, in doubles. `REG` only keeps the normal equations solvable when the guides leave
-- an offset free. The manual sliders count as zero: rendering adds them on top.
local function solve_guides(base: Geom, frame: vector, guides: { { start: vector, stop: vector } }): (number, number, number)
	local REG = 1e-9
	local g = table.clone(base)
	g.vertical, g.horizontal, g.rotate = 0, 0, 0
	local vertical = {}
	local any_vertical, any_horizontal = false, false
	for i, guide in guides do
		local dx, dy = r32(guide.stop.x - guide.start.x), r32(guide.stop.y - guide.start.y)
		vertical[i] = math.abs(dy) >= math.abs(dx)
		any_vertical = any_vertical or vertical[i]
		any_horizontal = any_horizontal or not vertical[i]
	end
	-- A single guide can only level; keystone would be underdetermined.
	local active = { #guides > 1 and any_vertical, #guides > 1 and any_horizontal, true }
	local bounds = { { -VERTICAL_RANGE, VERTICAL_RANGE }, { -HORIZONTAL_RANGE, HORIZONTAL_RANGE }, { -ROTATE_RANGE, ROTATE_RANGE } }
	local function residuals(x: { number }): { number }
		g.guide_vertical, g.guide_horizontal, g.guide_rotate = r32(x[1]), r32(x[2]), r32(x[3])
		local w = warp_of(g, frame)
		local r = table.create(#guides)
		for i, guide in guides do
			r[i] = residual(w, guide, vertical[i])
		end
		return r
	end
	local function cost(x: { number }): number
		local s = 0
		for _, v in residuals(x) do
			s += v * v
		end
		return s + (x[1] * x[1] + x[2] * x[2] + x[3] * x[3]) * REG
	end
	local x = { 0, 0, 0 }
	local c = cost(x)
	local lambda = 1e-3
	for _ = 1, 64 do
		local r = residuals(x)
		local done = true
		for _, v in r do
			done = done and math.abs(v) < 1e-7
		end
		if done then
			break
		end
		local jac = table.create(#r)
		for k = 1, #r do
			jac[k] = { 0, 0, 0 }
		end
		for j = 1, 3 do
			if active[j] then
				local xp = table.clone(x)
				xp[j] = math.min(xp[j] + 0.25, bounds[j][2])
				if xp[j] - x[j] < 1e-6 then
					xp[j] = math.max(x[j] - 0.25, bounds[j][1])
					local step = x[j] - xp[j]
					if step >= 1e-6 then
						local rp = residuals(xp)
						for k = 1, #r do
							jac[k][j] = (r[k] - rp[k]) / step
						end
					end
				else
					local step = xp[j] - x[j]
					local rp = residuals(xp)
					for k = 1, #r do
						jac[k][j] = (rp[k] - r[k]) / step
					end
				end
			end
		end
		local a = { { 0, 0, 0 }, { 0, 0, 0 }, { 0, 0, 0 } }
		local b = { 0, 0, 0 }
		for i = 1, 3 do
			if not active[i] then
				a[i][i] = 1
				continue
			end
			for k = 1, #r do
				b[i] -= jac[k][i] * r[k]
			end
			b[i] -= REG * x[i]
			for j = 1, 3 do
				if active[j] then
					local s = 0
					for k = 1, #r do
						s += jac[k][i] * jac[k][j]
					end
					a[i][j] = s
				end
			end
			a[i][i] += REG
			a[i][i] = a[i][i] * (1 + lambda) + 1e-12
		end
		local ok, delta = pcall(prism.solve3, a, b)
		if not ok or not delta then
			break
		end
		local trial = {}
		for i = 1, 3 do
			trial[i] = math.clamp(x[i] + delta[i], bounds[i][1], bounds[i][2])
		end
		local trial_cost = cost(trial)
		if trial_cost < c then
			local step = 0
			for i = 1, 3 do
				step = math.max(step, math.abs(trial[i] - x[i]))
			end
			x, c = trial, trial_cost
			lambda = math.max(lambda * 0.3, 1e-9)
			if step < 1e-4 then
				break
			end
		else
			lambda = math.min(lambda * 10, 1e9)
			if lambda >= 1e9 then
				break
			end
		end
	end
	return r32(x[1]), r32(x[2]), r32(x[3])
end

-- `p` with its `crop` and `geometry` open to `set`, and the writes made through it.
local function draft(p: any): (any, Writes)
	local function open(t: any): any
		if type(t) ~= "table" then
			return t
		end
		local copy = {}
		for k, v in t do
			copy[k] = v
		end
		return copy
	end
	local q = open(p)
	q.crop, q.geometry = open(p.crop), open(p.geometry)
	return q, {}
end

local function set(q: any, writes: Writes, group: string, key: string, v: any)
	q[group][key] = v
	writes[group .. "." .. key] = v
end

-- Refreshes the hidden guided offsets for the current guides when `solve`; without a solve
-- it only clears them when there is no shown guide.
local function update_guide_solution(q: any, writes: Writes, ctx: Ctx, solve: boolean)
	local shown = {}
	for _, guide in stored_guides(q) do
		if guide.enabled then
			table.insert(shown, guide)
		end
	end
	if not q.geometry then
		return
	end
	local v, h, r = 0, 0, 0
	if #shown > 0 then
		if not solve then
			return
		end
		v, h, r = solve_guides(geom(q, ctx), frame_of(ctx.frame_pt), shown)
	end
	set(q, writes, "geometry", "guide_vertical", v)
	set(q, writes, "geometry", "guide_horizontal", h)
	set(q, writes, "geometry", "guide_rotate", r)
end

-- ── hooks ───────────────────────────────────────────────────────────

function hooks.inverse(p: Params, ctx: Ctx, pt: vector): vector
	return inverse_map(map_of(geom(p, ctx), frame_of(ctx.frame_pt)), pt)
end

function hooks.forward(p: Params, ctx: Ctx, pt: vector): vector
	return forward_map(map_of(geom(p, ctx), frame_of(ctx.frame_pt)), pt)
end

-- The output frame of input frame `frame`: the effective crop.
function hooks.bounds(p: Params, ctx: Ctx, frame: Rect): Rect
	local g = geom_with(p, PERSP_FOCAL)
	return effective_crop(g, pre_crop_frame(g, frame_of(frame)))
end

-- The crop box, to move, and its corners, to resize (pre-crop frame).
function hooks.handles(p: Params, ctx: Ctx): { Handle }
	local g = geom_with(p, PERSP_FOCAL)
	local r = effective_crop(g, pre_crop_frame(g, frame_of(ctx.frame_pt)))
	local centre = vector.create(r32(r.min.x + r.max.x) * 0.5, r32(r.min.y + r.max.y) * 0.5)
	return {
		{ id = "rect", at = centre, shape = { rect = r } },
		{ id = "tl", at = r.min, shape = "point" },
		{ id = "tr", at = vector.create(r.max.x, r.min.y), shape = "point" },
		{ id = "br", at = r.max, shape = "point" },
		{ id = "bl", at = vector.create(r.min.x, r.max.y), shape = "point" },
	}
end

-- A corner (`tl`, `tr`, `br`, `bl`) resizes the box against the opposite corner, keeping
-- the aspect preset, anywhere in the frame; `rect` moves the whole box so its centre is at
-- `at`, keeping its size, inside the frame (Constrain crop doesn't limit it).
function hooks.drag(p: Params, ctx: Ctx, id: string, at: vector): Writes?
	local g = geom_with(p, PERSP_FOCAL)
	local pre = pre_crop_frame(g, frame_of(ctx.frame_pt))
	local r = effective_crop(g, pre)
	if not p.crop then
		return nil
	end
	if id == "rect" then
		local w, h = math.min(r32(r.max.x - r.min.x), pre.x), math.min(r32(r.max.y - r.min.y), pre.y)
		local x = math.clamp(r32(at.x - r32(w * 0.5)), 0, r32(pre.x - w))
		local y = math.clamp(r32(at.y - r32(h * 0.5)), 0, r32(pre.y - h))
		return { ["crop.rect"] = { min = vector.create(x, y), max = vector.create(x + w, y + h) } }
	end
	local anchor, sx, sy
	if id == "tl" then
		anchor, sx, sy = r.max, -1, -1
	elseif id == "tr" then
		anchor, sx, sy = vector.create(r.min.x, r.max.y), 1, -1
	elseif id == "br" then
		anchor, sx, sy = r.min, 1, 1
	elseif id == "bl" then
		anchor, sx, sy = vector.create(r.max.x, r.min.y), -1, 1
	else
		return nil
	end
	local max_w = math.max(if sx > 0 then r32(pre.x - anchor.x) else anchor.x, r32(1e-4))
	local max_h = math.max(if sy > 0 then r32(pre.y - anchor.y) else anchor.y, r32(1e-4))
	local min_side = math.max(r32(math.min(pre.x, pre.y) * r32(0.02)), r32(1e-3))
	local w = math.clamp(r32(r32(at.x - anchor.x) * sx), math.min(min_side, max_w), max_w)
	local h = math.clamp(r32(r32(at.y - anchor.y) * sy), math.min(min_side, max_h), max_h)
	local ar = target_aspect(g.crop_aspect, g.orientation, pre)
	if ar then
		local t_max = math.min(r32(max_w / ar), max_h)
		local t_min = math.min(math.max(r32(min_side / ar), min_side), t_max)
		local t = math.clamp(r32(r32(r32(w * ar) + h) / r32(r32(ar * ar) + 1)), t_min, t_max)
		w, h = r32(t * ar), t
	end
	local other = vector.create(anchor.x + sx * w, anchor.y + sy * h)
	return { ["crop.rect"] = { min = vector.min(anchor, other), max = vector.max(anchor, other) } }
end

-- The Geometry tab's changes that can uncover the cropped output.
local UNCOVERS = {
	["geometry.distortion"] = true,
	["geometry.vertical"] = true,
	["geometry.horizontal"] = true,
	["geometry.rotate"] = true,
	["geometry.aspect"] = true,
	["geometry.offset_x"] = true,
	["geometry.offset_y"] = true,
	["geometry.guides"] = true,
}

-- Level linking:
-- - Straighten and `geometry.rotate` are one value shown at both levels, including whole-
--   struct writes to `crop` or `geometry`.
-- - Rotate 90° resets the crop rect (it lived in the old orientation).
-- - Flips mirror the crop rect in the pre-crop frame, so the same content stays framed.
-- - Constrain crop (`geometry.constrain`): while on, a Geometry change that can uncover the
--   cropped output sets Scale to the fit (`fit_scale`); switching it on fits, off returns
--   to 100 %. Lowering Scale below the fit by hand turns it off. If even 400 % can't cover
--   the crop, Scale stays at 400 % and Constrain is turned off. Crop & Rotate changes never
--   refit: its view shows the photo at 100 %, so a crop rect written there takes Scale back
--   to 100 %.
-- - Guided Upright solves the hidden `guide_*` offsets whenever the guides or Distortion
--   change.
function hooks.on_change(p: Params, ctx: Ctx, path: string, was: any?): Writes?
	local frame = frame_of(ctx.frame_pt)
	local q, writes = draft(p)
	local crop, geo = q.crop, q.geometry
	local first_guide = path == "geometry.guides" and (was == nil or #was == 0) and #stored_guides(q) > 0
	if first_guide and geo then
		set(q, writes, "geometry", "vertical", 0)
		set(q, writes, "geometry", "horizontal", 0)
		set(q, writes, "geometry", "rotate", 0)
		if crop then
			set(q, writes, "crop", "straighten", 0)
		end
	end
	if path == "crop" then
		if geo then
			set(q, writes, "geometry", "rotate", float(crop, "straighten", 0))
		end
	elseif path == "geometry" then
		if crop then
			set(q, writes, "crop", "straighten", float(geo, "rotate", 0))
		end
		return writes
	elseif path == "crop.straighten" then
		if geo then
			set(q, writes, "geometry", "rotate", float(crop, "straighten", 0))
		end
	elseif path == "geometry.rotate" then
		if crop then
			set(q, writes, "crop", "straighten", float(geo, "rotate", 0))
		end
	elseif path == "crop.rotate90" then
		if crop then
			set(q, writes, "crop", "rect", { min = vector.create(0, 0), max = vector.create(100, 100) })
		end
	elseif (path == "crop.flip_h" or path == "crop.flip_v") and crop then
		local g = geom_with(q, PERSP_FOCAL)
		local pre = pre_crop_frame(g, frame)
		local lo, hi = g.crop_min, g.crop_max
		if path == "crop.flip_h" then
			-- The full width framed: mirroring would write it out of bounds, and the content
			-- is the same either way.
			if not (lo.x <= 0 and hi.x >= pre.x) then
				local a, b = math.clamp(lo.x, 0, pre.x), math.clamp(hi.x, 0, pre.x)
				lo, hi = vector.create(pre.x - b, lo.y), vector.create(pre.x - a, hi.y)
			end
		elseif not (lo.y <= 0 and hi.y >= pre.y) then
			local a, b = math.clamp(lo.y, 0, pre.y), math.clamp(hi.y, 0, pre.y)
			lo, hi = vector.create(lo.x, pre.y - b), vector.create(hi.x, pre.y - a)
		end
		set(q, writes, "crop", "rect", { min = lo, max = hi })
	end
	-- Guides and offsets live in the transform's input frame: only the guides and
	-- Distortion (applied before the keystone) move where a guide lands.
	update_guide_solution(q, writes, ctx, path == "geometry.guides" or path == "geometry.distortion")
	if not geo then
		return writes
	end
	local constrain = geo.constrain ~= false
	if path == "geometry.constrain" then
		-- Turning it on when even 400 % can't cover is refused by the app (the toggle is
		-- disabled then).
		set(q, writes, "geometry", "scale", if constrain then (fit_scale(q, ctx)) else 100)
		set(q, writes, "geometry", "scale_manual", false)
	elseif path == "geometry.scale" then
		local sc = float(geo, "scale", 100)
		local manual = sc ~= 100
		set(q, writes, "geometry", "scale_manual", manual)
		if not manual and constrain then
			set(q, writes, "geometry", "scale", (fit_scale(q, ctx)))
		elseif manual and constrain and sc < (fit_scale(q, ctx)) then
			set(q, writes, "geometry", "constrain", false)
		end
	elseif path == "crop.rect" then
		if constrain and float(geo, "scale", 100) > 100 then
			set(q, writes, "geometry", "scale", 100)
			set(q, writes, "geometry", "scale_manual", false)
		end
	elseif constrain and UNCOVERS[path] then
		local scale, covered = fit_scale(q, ctx)
		set(q, writes, "geometry", "scale", scale)
		set(q, writes, "geometry", "scale_manual", false)
		if not covered then
			set(q, writes, "geometry", "constrain", false)
		end
	end
	return writes
end

-- Whether every Geometry field but `constrain` is untouched: the warps at their defaults,
-- no guides (shown or hidden), Scale not set by hand. Straighten's `geometry.rotate`
-- doesn't count.
local function geometry_is_untouched(p: any): boolean
	local g = geom_with(p, PERSP_FOCAL)
	return g.distortion == 0
		and total_vertical(g) == 0
		and total_horizontal(g) == 0
		and g.aspect == 0
		and g.offset_x == 0
		and g.offset_y == 0
		and #stored_guides(p) == 0
		and not g.scale_manual
end

-- v1 → v2 → v3 → v4 → v5 → v6.
-- - v1 → v2: v1 had `crop.{rect, aspect, portrait}`, `rotate.{straighten, rotate90,
--   flip_h, flip_v}` and `perspective.{vertical, horizontal, rotate, aspect, scale,
--   offset_*}`, and straighten shrank the frame. v2 keeps the frame, so every v1 record
--   starts with Constrain crop on, the closest match to v1's auto-crop.
-- - v2 → v3: `constrain` moves from `crop` to `geometry`.
-- - v3 → v4: adds the hidden fields at their defaults (no saved edits had them).
-- - v4 → v5: each guide gets `enabled` true.
-- - v5 → v6: `constrain` defaults to true and alone decides. v5 constrained while Geometry
--   was untouched whatever `constrain` said, so such a record gets true; any other keeps
--   its stored value (missing meant v5's default, false).
local function clamped_float(t: any, key: string, default: number, param: string): number
	return prism.clamped(param, float(t, key, default))
end

hooks.migrate = {
	[1] = function(p: any): Writes
		local crop, rot, persp = p.crop or {}, p.rotate or {}, p.perspective or {}
		local aspect = math.min(index_of(crop.aspect, ASPECTS) or 0, 7)
		local orientation = if bool(crop, "portrait", false) then 2 elseif aspect >= 2 then 1 else 0
		local rotate = math.clamp(r32(float(rot, "straighten", 0) + float(persp, "rotate", 0)), -45, 45)
		local turns = math.min(index_of(rot.rotate90, TURNS) or 0, 3)
		return {
			crop = {
				rect = if type(crop.rect) == "table" then crop.rect else { min = vector.create(0, 0), max = vector.create(100, 100) },
				aspect = ASPECT_KEYS[aspect + 1],
				orientation = ORIENTATION_KEYS[orientation + 1],
				straighten = rotate,
				rotate90 = TURN_KEYS[turns + 1],
				flip_h = bool(rot, "flip_h", false),
				flip_v = bool(rot, "flip_v", false),
				constrain = true,
			},
			geometry = {
				distortion = 0,
				vertical = clamped_float(persp, "vertical", 0, "geometry.vertical"),
				horizontal = clamped_float(persp, "horizontal", 0, "geometry.horizontal"),
				rotate = rotate,
				aspect = clamped_float(persp, "aspect", 0, "geometry.aspect"),
				scale = math.clamp(float(persp, "scale", 100), SCALE_MIN, SCALE_MAX),
				offset_x = clamped_float(persp, "offset_x", 0, "geometry.offset_x"),
				offset_y = clamped_float(persp, "offset_y", 0, "geometry.offset_y"),
			},
		}
	end,
	[2] = function(p: any): Writes?
		if not p.geometry then
			return nil
		end
		return { ["geometry.constrain"] = (p.crop and p.crop.constrain) == true }
	end,
	[3] = function(p: any): Writes?
		if not p.geometry then
			return nil
		end
		return {
			["geometry.scale_manual"] = false,
			["geometry.guides"] = {},
			["geometry.guide_vertical"] = 0,
			["geometry.guide_horizontal"] = 0,
			["geometry.guide_rotate"] = 0,
		}
	end,
	[4] = function(p: any): Writes?
		if not p.geometry or type(p.geometry.guides) ~= "table" then
			return nil
		end
		local writes: Writes = {}
		for i, guide in p.geometry.guides do
			if type(guide) == "table" and guide.enabled == nil then
				writes[`geometry.guides.{i - 1}.enabled`] = true
			end
		end
		return writes
	end,
	[5] = function(p: any): Writes?
		if not p.geometry then
			return nil
		end
		return { ["geometry.constrain"] = geometry_is_untouched(p) or p.geometry.constrain == true }
	end,
}

return hooks
