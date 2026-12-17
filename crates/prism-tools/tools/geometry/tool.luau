--!strict
type Guide = { start: vector, ["end"]: vector, enabled: boolean }
type Corners = { top_left: vector, top_right: vector, bottom_right: vector, bottom_left: vector }
type Crop = {
	rect: Rect,
	corners: Corners,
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
type Quad = { vector }

local hooks: Hooks<Params> = {}

local function rounded_to_f32_without_a_host_call(x: number): number
	local components_are_f32 = vector.create(x, 0, 0)
	return components_are_f32.x
end
local r32 = rounded_to_f32_without_a_host_call

local FULL_FRAME_DIAGONAL_MM = r32(43.266615)
local LENS_FOCAL_MAX = 1000
local OUTSIDE_THE_INPUT = vector.create(OUTSIDE_THE_INPUT_COORDINATE, OUTSIDE_THE_INPUT_COORDINATE)
local SCALE_PERCENT_MIN, SCALE_PERCENT_MAX = 50, 400
local F32_RAD_PER_DEG = r32(r32(math.pi) / 180)
local MIN_POSITIVE = 1.1754943508222875e-38

local ASPECTS = table.freeze({ original = 0, free = 1, ["1_1"] = 2, ["4_5"] = 3, ["5_7"] = 4, ["3_4"] = 5, ["2_3"] = 6, ["9_16"] = 7, perspective = 8 })
local ASPECT_KEYS = table.freeze({ "original", "free", "1_1", "4_5", "5_7", "3_4", "2_3", "9_16", "perspective" })
local ORIENTATIONS = table.freeze({ auto = 0, landscape = 1, portrait = 2 })
local ORIENTATION_KEYS = table.freeze({ "auto", "landscape", "portrait" })
local CORNER_KEYS = table.freeze({ "top_left", "top_right", "bottom_right", "bottom_left" })
local CORNERS_OF_THE_RECT: Quad = table.freeze({ vector.create(0, 0), vector.create(1, 0), vector.create(1, 1), vector.create(0, 1) })
local TURNS = table.freeze({ ["0"] = 0, ["90"] = 1, ["180"] = 2, ["270"] = 3 })
local TURN_KEYS = table.freeze({ "0", "90", "180", "270" })

local function enum_index_from_key_or_unnamed_saved_index(v: any, keys: { [string]: number }): number?
	if type(v) == "table" and type(v.unresolved_enum_index) == "number" then
		return v.unresolved_enum_index
	end
	return if type(v) == "string" then keys[v] else nil
end

local function sin_cos(degrees: number): (number, number)
	local a = r32(degrees * F32_RAD_PER_DEG)
	return r32(math.sin(a)), r32(math.cos(a))
end

type Geom = {
	crop_min: vector,
	crop_max: vector,
	crop_corners: Quad,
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

local function cross2(a: vector, b: vector): number
	return a.x * b.y - a.y * b.x
end

local function is_convex(quad: Quad): boolean
	for i = 1, 4 do
		local a, b, c = quad[i], quad[i % 4 + 1], quad[(i + 1) % 4 + 1]
		if not (cross2(b - a, c - b) >= SMALLEST_CONVEX_TURN) then
			return false
		end
	end
	return true
end

local function saved_corners_or_those_of_the_rect(crop: any): Quad
	local saved = if crop then crop.corners else nil
	if type(saved) ~= "table" then
		return CORNERS_OF_THE_RECT
	end
	local quad: Quad = {}
	for i, key in CORNER_KEYS do
		if typeof(saved[key]) ~= "vector" then
			return CORNERS_OF_THE_RECT
		end
		quad[i] = saved[key]
	end
	return if is_convex(quad) then quad else CORNERS_OF_THE_RECT
end

local function corners_by_key(quad: Quad): Corners
	return { top_left = quad[1], top_right = quad[2], bottom_right = quad[3], bottom_left = quad[4] }
end

local function geom_with(p: any, focal: number): Geom
	local crop, geo = p.crop, p.geometry
	local rect = if crop and type(crop.rect) == "table" then crop.rect else nil
	return {
		crop_min = if rect then rect.min else vector.create(0, 0),
		crop_max = if rect then rect.max else vector.create(1, 1),
		crop_corners = saved_corners_or_those_of_the_rect(crop),
		crop_aspect = (if crop then enum_index_from_key_or_unnamed_saved_index(crop.aspect, ASPECTS) else nil) or 0,
		orientation = (if crop then enum_index_from_key_or_unnamed_saved_index(crop.orientation, ORIENTATIONS) else nil) or 0,
		rotate90 = ((if crop then enum_index_from_key_or_unnamed_saved_index(crop.rotate90, TURNS) else nil) or 0) % 4,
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

local function size_of(r: Rect): vector
	return r.max - r.min
end

local function keystone_focal_in_long_edges(ctx: Ctx, frame_with_the_sensors_aspect: vector): number
	local lens = ctx.lens
	if not lens or not lens.focal_length or not lens.crop_factor then
		return FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN
	end
	local mm, crop = r32(lens.focal_length), r32(lens.crop_factor)
	if not (mm > 0 and crop > 0 and mm < math.huge and crop < math.huge) then
		return FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN
	end
	local sensor_diagonal_mm = r32(FULL_FRAME_DIAGONAL_MM / crop)
	local of_diagonal = math.min(r32(mm / sensor_diagonal_mm), LENS_FOCAL_MAX)
	local w, h = frame_with_the_sensors_aspect.x, frame_with_the_sensors_aspect.y
	local focal = r32(r32(of_diagonal * r32(math.sqrt(w * w + h * h))) / math.max(w, h, r32(1e-6)))
	if focal - focal == 0 then
		return math.clamp(focal, FOCAL_MIN, FOCAL_MAX)
	end
	return FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN
end

local function geom(p: any, ctx: Ctx): Geom
	return geom_with(p, keystone_focal_in_long_edges(ctx, size_of(ctx.frame_pt)))
end

local function total_vertical(g: Geom): number
	return math.clamp(r32(g.vertical + g.guide_vertical), -VERTICAL_RANGE, VERTICAL_RANGE)
end

local function total_horizontal(g: Geom): number
	return math.clamp(r32(g.horizontal + g.guide_horizontal), -HORIZONTAL_RANGE, HORIZONTAL_RANGE)
end

local function total_rotate(g: Geom): number
	return math.clamp(r32(g.rotate + g.guide_rotate), -ROTATE_RANGE, ROTATE_RANGE)
end

local function warp_is_identity_whatever_the_scale(g: Geom): boolean
	return g.distortion == 0
		and total_vertical(g) == 0
		and total_horizontal(g) == 0
		and total_rotate(g) == 0
		and g.aspect == 0
		and g.offset_x == 0
		and g.offset_y == 0
end

local function transform_is_identity(g: Geom): boolean
	return warp_is_identity_whatever_the_scale(g) and g.scale == PERCENT
end

local function pre_crop_frame(g: Geom, frame: vector): vector
	return if g.rotate90 % 2 == 1 then vector.create(frame.y, frame.x) else frame
end

local function frames_landscape(orientation: number, pre: vector): boolean
	return if orientation == ORIENTATION_LANDSCAPE then true elseif orientation == ORIENTATION_PORTRAIT then false else pre.x >= pre.y
end

local function preset_width_over_height(aspect: number, orientation: number, pre: vector): number?
	if aspect == ASPECT_FREE or aspect == ASPECT_PERSPECTIVE then
		return nil
	end
	local preset = PRESET_ASPECT_WIDTH_OVER_HEIGHT[aspect - FIRST_PRESET_ASPECT + 1]
	local r = preset or r32(pre.x / math.max(pre.y, SMALLEST_FRAME_SIDE))
	local landscape = frames_landscape(orientation, pre)
	local inv = r32(1 / r)
	return if landscape then math.max(r, inv) else math.min(r, inv)
end

local function finite_or(v: number, fallback: number): number
	return if v - v == 0 then v else fallback
end

local function effective_crop(g: Geom, pre: vector): Rect
	local lo = vector.create(
		math.clamp(finite_or(g.crop_min.x, 0), 0, pre.x),
		math.clamp(finite_or(g.crop_min.y, 0), 0, pre.y)
	)
	local hi = vector.create(
		math.clamp(finite_or(g.crop_max.x, pre.x), lo.x, pre.x),
		math.clamp(finite_or(g.crop_max.y, pre.y), lo.y, pre.y)
	)
	local sw, sh = math.max(r32(hi.x - lo.x), SMALLEST_CROP_SIDE), math.max(r32(hi.y - lo.y), SMALLEST_CROP_SIDE)
	local ar = preset_width_over_height(g.crop_aspect, g.orientation, pre)
	if not ar then
		return { min = lo, max = vector.create(lo.x + sw, lo.y + sh) }
	end
	local cur = r32(sw / sh)
	if math.abs(r32(cur - ar)) <= r32(ASPECT_MATCH_TOLERANCE * math.max(ar, 1)) then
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

type CornerPin = {
	min: vector,
	size: vector,
	straightened: vector,
	top_left: vector,
	along_u: vector,
	along_v: vector,
	vanishing: vector,
}

local function crop_quad(g: Geom, crop: Rect): Quad
	local corners = if g.crop_aspect == ASPECT_PERSPECTIVE then g.crop_corners else CORNERS_OF_THE_RECT
	local size = size_of(crop)
	local quad: Quad = {}
	for i, at in corners do
		quad[i] = crop.min + at * size
	end
	return quad
end

local function corner_pin(g: Geom, crop: Rect): CornerPin?
	if g.crop_aspect ~= ASPECT_PERSPECTIVE or g.crop_corners == CORNERS_OF_THE_RECT then
		return nil
	end
	local tl, tr, br, bl = table.unpack(g.crop_corners)
	local right, bottom, skew = tr - br, bl - br, tl - tr + br - bl
	local vanishing = vector.create(cross2(skew, bottom), cross2(right, skew)) / cross2(right, bottom)
	local size = size_of(crop)
	local function edge(a: vector, b: vector): number
		return vector.magnitude((b - a) * size)
	end
	return {
		min = crop.min,
		size = size,
		straightened = vector.create(math.max(edge(tl, tr), edge(bl, br)), math.max(edge(tr, br), edge(tl, bl))),
		top_left = tl,
		along_u = (tr - tl) * (1 + vanishing.x),
		along_v = (bl - tl) * (1 + vanishing.y),
		vanishing = vanishing,
	}
end

local function pinned_from_straightened(pin: CornerPin, out: vector): vector
	local u, v = out.x / pin.straightened.x, out.y / pin.straightened.y
	local depth = 1 + pin.vanishing.x * u + pin.vanishing.y * v
	local within_the_rect = pin.top_left + (pin.along_u * u + pin.along_v * v) / depth
	return pin.min + within_the_rect * pin.size
end

local function straightened_from_pinned(pin: CornerPin, at: vector): vector
	local from_top_left = vector.create((at.x - pin.min.x) / pin.size.x, (at.y - pin.min.y) / pin.size.y) - pin.top_left
	local u_axis = pin.along_u - from_top_left * pin.vanishing.x
	local v_axis = pin.along_v - from_top_left * pin.vanishing.y
	local in_front_of_the_horizon = cross2(u_axis, v_axis)
	if in_front_of_the_horizon <= KEYSTONE_HORIZON * cross2(pin.along_u, pin.along_v) then
		return OUTSIDE_THE_INPUT
	end
	return vector.create(
		cross2(from_top_left, v_axis) / in_front_of_the_horizon * pin.straightened.x,
		cross2(u_axis, from_top_left) / in_front_of_the_horizon * pin.straightened.y
	)
end

local function output_size(crop: Rect, pin: CornerPin?): vector
	return if pin then pin.straightened else size_of(crop)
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

type Warp = {
	identity: boolean,
	cx: number,
	cy: number,
	long_edge: number,
	distortion: boolean,
	k: number,
	half_diagonal_squared: number,
	monotone_branch_ends_at_r: number,
	monotone_branch_end_maps_to_r: number,
	three_k: number,
	keystone: boolean,
	focal: number,
	sa: number,
	ca: number,
	sb: number,
	cb: number,
	inverse_keystone_x: number,
	inverse_keystone_y: number,
	inverse_keystone_xy: number,
	rotate: boolean,
	sr: number,
	cr: number,
	inverse_sr: number,
	inverse_cr: number,
	aspect_stretch: number,
	scale: number,
	offset_x: number,
	offset_y: number,
}

local function warp_of(g: Geom, frame: vector): Warp
	local d = math.max(frame.x, frame.y)
	local w = {
		identity = transform_is_identity(g),
		cx = frame.x * 0.5,
		cy = frame.y * 0.5,
		long_edge = d,
		distortion = g.distortion ~= 0,
		k = 0,
		half_diagonal_squared = 1,
		monotone_branch_ends_at_r = math.huge,
		monotone_branch_end_maps_to_r = math.huge,
		three_k = 0,
		keystone = false,
		focal = g.focal,
		sa = 0,
		ca = 1,
		sb = 0,
		cb = 1,
		inverse_keystone_x = 0,
		inverse_keystone_y = 0,
		inverse_keystone_xy = 0,
		rotate = false,
		sr = 0,
		cr = 1,
		inverse_sr = 0,
		inverse_cr = 1,
		aspect_stretch = r32(2 ^ r32(g.aspect / ASPECT_PERCENT_PER_STOP)),
		scale = math.max(r32(g.scale / PERCENT), SMALLEST_SCALE_FRACTION),
		offset_x = r32(g.offset_x / OFFSET_PERCENT_PER_LONG_EDGE),
		offset_y = r32(g.offset_y / OFFSET_PERCENT_PER_LONG_EDGE),
	}
	if w.distortion then
		local k = r32(r32(-g.distortion / PERCENT) * DISTORT_MAX_K)
		w.k = k
		w.half_diagonal_squared = r32(r32(r32(r32(frame.x * frame.x) + r32(frame.y * frame.y)) * 0.25) / r32(d * d))
		w.three_k = r32(3 * k)
		if k < 0 then
			local r_max = r32(math.sqrt(r32(1 / r32(-3 * k))))
			w.monotone_branch_ends_at_r = r_max
			w.monotone_branch_end_maps_to_r = r32(r_max * r32(1 + r32(r32(k * r_max) * r_max)))
		end
	end
	local vertical, horizontal = total_vertical(g), total_horizontal(g)
	if vertical ~= 0 or horizontal ~= 0 then
		local sa, ca = sin_cos(r32(r32(vertical / PERCENT) * PERSP_MAX_DEG))
		local sb, cb = sin_cos(r32(r32(horizontal / PERCENT) * PERSP_MAX_DEG))
		local f = g.focal
		w.keystone = true
		w.sa, w.ca, w.sb, w.cb = sa, ca, sb, cb
		w.inverse_keystone_x = r32(sb / r32(f * cb))
		w.inverse_keystone_y = r32(sa / r32(r32(f * ca) * cb))
		w.inverse_keystone_xy = r32(r32(sa * sb) / r32(ca * cb))
	end
	local rotate = total_rotate(g)
	if rotate ~= 0 then
		w.rotate = true
		w.sr, w.cr = sin_cos(rotate)
		w.inverse_sr, w.inverse_cr = sin_cos(-rotate)
	end
	return w
end

local NEWTON_STEPS = 32

local function distorted_radius_on_the_monotone_branch(w: Warp, ri: number): number
	local k, r_max, k3 = w.k, w.monotone_branch_ends_at_r, w.three_k
	local r = math.min(ri, r_max)
	for _ = 1, NEWTON_STEPS do
		local f = r32(r32(r * r32(1 + r32(r32(k * r) * r))) - ri)
		local df = r32(1 + r32(r32(k3 * r) * r))
		local nxt = math.clamp(r32(r - r32(f / math.max(df, r32(1e-6)))), 0, r_max)
		if math.abs(r32(nxt - r)) <= r32(r32(1e-7) * math.max(r, 1)) then
			return nxt
		end
		r = nxt
	end
	return r
end

local function fwd_transform(p: vector, w: Warp): vector
	if w.identity then
		return p
	end
	local d = w.long_edge
	local ux, uy = r32(r32(p.x - w.cx) / d), r32(r32(p.y - w.cy) / d)

	if w.distortion then
		local ri = r32(math.sqrt(r32(r32(r32(ux * ux) + r32(uy * uy)) / w.half_diagonal_squared)))
		if ri > 0 then
			if w.k < 0 and ri >= w.monotone_branch_end_maps_to_r then
				return OUTSIDE_THE_INPUT
			end
			local s = r32(distorted_radius_on_the_monotone_branch(w, ri) / ri)
			ux, uy = r32(ux * s), r32(uy * s)
		end
	end

	if w.keystone then
		local sa, ca, sb, cb = w.sa, w.ca, w.sb, w.cb
		local h = r32(1 + r32(r32(r32(sb * ux) + r32(r32(sa * cb) * uy)) / w.focal))
		if h <= KEYSTONE_HORIZON then
			return OUTSIDE_THE_INPUT
		end
		ux, uy = r32(r32(r32(cb * ux) - r32(r32(sa * sb) * uy)) / h), r32(r32(ca * uy) / h)
	end

	if w.rotate then
		local sr, cr = w.sr, w.cr
		ux, uy = r32(r32(ux * cr) - r32(uy * sr)), r32(r32(ux * sr) + r32(uy * cr))
	end

	ux = r32(r32(r32(ux * w.aspect_stretch) * w.scale) + w.offset_x)
	uy = r32(r32(r32(uy / w.aspect_stretch) * w.scale) + w.offset_y)
	return vector.create(w.cx + r32(ux * d), w.cy + r32(uy * d))
end

local function centred_before_undistorting_nil_past_the_keystone_horizon(q: vector, w: Warp): vector?
	local d = w.long_edge
	local ux, uy = r32(r32(q.x - w.cx) / d), r32(r32(q.y - w.cy) / d)
	ux = r32(r32(ux - w.offset_x) / w.scale)
	uy = r32(r32(uy - w.offset_y) / w.scale)
	ux, uy = r32(ux / w.aspect_stretch), r32(uy * w.aspect_stretch)
	if w.rotate then
		local sr, cr = w.inverse_sr, w.inverse_cr
		ux, uy = r32(r32(ux * cr) - r32(uy * sr)), r32(r32(ux * sr) + r32(uy * cr))
	end
	if w.keystone then
		local h = r32(r32(1 - r32(w.inverse_keystone_x * ux)) - r32(w.inverse_keystone_y * uy))
		if h <= KEYSTONE_HORIZON then
			return nil
		end
		ux, uy = r32(r32(r32(ux / w.cb) + r32(w.inverse_keystone_xy * uy)) / h), r32(r32(uy / w.ca) / h)
	end
	return vector.create(ux, uy)
end

local function undistort(u: vector, w: Warp): vector
	local ux, uy = u.x, u.y
	if w.distortion then
		local k = w.k
		local r2 = r32(r32(r32(ux * ux) + r32(uy * uy)) / w.half_diagonal_squared)
		if k < 0 and r32(r2 * r32(-3 * k)) >= 1 then
			return OUTSIDE_THE_INPUT
		end
		local s = r32(1 + r32(k * r2))
		ux, uy = r32(ux * s), r32(uy * s)
	end
	return vector.create(w.cx + r32(ux * w.long_edge), w.cy + r32(uy * w.long_edge))
end

local function inv_transform(q: vector, w: Warp): vector
	if w.identity then
		return q
	end
	local u = centred_before_undistorting_nil_past_the_keystone_horizon(q, w)
	return if u then undistort(u, w) else OUTSIDE_THE_INPUT
end

type Map = {
	warp: Warp,
	frame: vector,
	pre: vector,
	crop: Rect,
	pin: CornerPin?,
	turns: number,
	flip_h: boolean,
	flip_v: boolean,
}

local function map_of(g: Geom, frame: vector): Map
	local pre = pre_crop_frame(g, frame)
	local crop = effective_crop(g, pre)
	return {
		warp = warp_of(g, frame),
		frame = frame,
		pre = pre,
		crop = crop,
		pin = corner_pin(g, crop),
		turns = g.rotate90,
		flip_h = g.flip_h,
		flip_v = g.flip_v,
	}
end

local function centred_output_before_crop_flips_and_turns(m: Map, out: vector): vector
	local q = if m.pin then pinned_from_straightened(m.pin, out) else out + m.crop.min
	if m.flip_h then
		q = vector.create(m.pre.x - q.x, q.y)
	end
	if m.flip_v then
		q = vector.create(q.x, m.pre.y - q.y)
	end
	return inv_rotate90(q, m.frame, m.turns)
end

local function inverse_map(m: Map, out: vector): vector
	return inv_transform(centred_output_before_crop_flips_and_turns(m, out), m.warp)
end

local function forward_map(m: Map, at: vector): vector
	local q = fwd_rotate90(fwd_transform(at, m.warp), m.frame, m.turns)
	if m.flip_h then
		q = vector.create(m.pre.x - q.x, q.y)
	end
	if m.flip_v then
		q = vector.create(q.x, m.pre.y - q.y)
	end
	return if m.pin then straightened_from_pinned(m.pin, q) else q - m.crop.min
end

local GREEN_PLANE = 2

local function green_plane_maps_inside_the_frame(warp: any, size: vector, p: vector): boolean
	local c = vector.create(warp.centre.x * size.x, warp.centre.y * size.y)
	local d = p - c
	local mx, my = math.max(c.x, r32(size.x - c.x)), math.max(c.y, r32(size.y - c.y))
	local m = math.max(r32(math.sqrt(r32(r32(mx * mx) + r32(my * my)))), MIN_POSITIVE)
	local r = r32(r32(math.sqrt(r32(r32(d.x * d.x) + r32(d.y * d.y)))) / m)
	local t = warp.ratios[GREEN_PLANE]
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

local EDGE_SAMPLES_DENSE_ENOUGH_FOR_A_DISTORTION_BULGE = 32

local function corners_bound_the_mapped_crop(g: Geom, lens_warp: any): boolean
	local affine_or_homography = g.distortion == 0
	local lens_warp_edges_are_curved = lens_warp ~= nil
	return affine_or_homography and not lens_warp_edges_are_curved
end

local function covered_where_the_straight_centred_edge_crosses_the_distortion_axes(
	m: Map,
	a: vector,
	b: vector,
	inside: (vector) -> boolean
): boolean
	local ua = centred_before_undistorting_nil_past_the_keystone_horizon(centred_output_before_crop_flips_and_turns(m, a), m.warp)
	local ub = centred_before_undistorting_nil_past_the_keystone_horizon(centred_output_before_crop_flips_and_turns(m, b), m.warp)
	if not (ua and ub) then
		return true
	end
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
	return true
end

local function covers_crop(g: Geom, frame: vector, warp: any): boolean
	local N = EDGE_SAMPLES_DENSE_ENOUGH_FOR_A_DISTORTION_BULGE
	local m = map_of(g, frame)
	local size = output_size(m.crop, m.pin)
	local w, h = size.x, size.y
	local tol = r32(r32(1e-5) * math.max(frame.x, frame.y))
	local max_x, max_y = r32(frame.x + tol), r32(frame.y + tol)
	local function inside(q: vector): boolean
		return q.x >= -tol and q.y >= -tol and q.x <= max_x and q.y <= max_y and (not warp or green_plane_maps_inside_the_frame(warp, frame, q))
	end
	local corners = { vector.create(0, 0), vector.create(w, 0), vector.create(w, h), vector.create(0, h) }
	if corners_bound_the_mapped_crop(g, warp) then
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
		if not covered_where_the_straight_centred_edge_crosses_the_distortion_axes(m, a, b, inside) then
			return false
		end
	end
	return true
end

local FIT_STEPS_PER_PERCENT = 100
local FIT_BISECTION_STEPS = 16

local function smallest_covering_scale_and_whether_it_covers(p: any, ctx: Ctx): (number, boolean)
	local frame = size_of(ctx.frame_pt)
	local g = geom(p, ctx)
	local warp = ctx.lens_warp
	if warp_is_identity_whatever_the_scale(g) and not warp then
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
	if not covers(SCALE_PERCENT_MAX) then
		return SCALE_PERCENT_MAX, false
	end
	local lo, hi = 100, SCALE_PERCENT_MAX
	local current_seeds_the_bracket_as_coverage_only_grows_with_scale = math.clamp(g.scale, lo, hi)
	local current = current_seeds_the_bracket_as_coverage_only_grows_with_scale
	if current > lo and current < hi then
		if covers(current) then
			hi = current
		else
			lo = current
		end
	end
	for _ = 1, FIT_BISECTION_STEPS do
		local mid = r32(r32(lo + hi) * 0.5)
		if covers(mid) then
			hi = mid
		else
			lo = mid
		end
	end
	return math.clamp(r32(math.ceil(r32(hi * FIT_STEPS_PER_PERCENT)) / FIT_STEPS_PER_PERCENT), 100, SCALE_PERCENT_MAX), true
end

local function stored_guides(p: any): { { start: vector, stop: vector, enabled: boolean } }
	local out = {}
	local list = p.geometry and p.geometry.guides
	if type(list) ~= "table" then
		return out
	end
	for _, v in list do
		if type(v) == "table" and typeof(v.start) == "vector" and typeof(v["end"]) == "vector" then
			table.insert(out, { start = v.start, stop = v["end"], enabled = v.enabled ~= false })
		end
	end
	return out
end

local function residual(w: Warp, guide: { start: vector, stop: vector }, vertical: boolean): number
	local a, b = fwd_transform(guide.start, w), fwd_transform(guide.stop, w)
	if a == OUTSIDE_THE_INPUT or b == OUTSIDE_THE_INPUT then
		return 1
	end
	local dx, dy = r32(b.x - a.x), r32(b.y - a.y)
	local len = math.max(r32(math.sqrt(dx * dx + dy * dy)), r32(1e-6))
	return r32((if vertical then dx else dy) / len)
end

local REGULARISATION_KEEPING_AN_UNCONSTRAINED_OFFSET_SOLVABLE = 1e-9
local LEVENBERG_MARQUARDT_STEPS = 64
local FORWARD_DIFFERENCE_STEP = 0.25

local function without_the_manual_sliders_that_rendering_adds_on_top(base: Geom): Geom
	local g = table.clone(base)
	g.vertical, g.horizontal, g.rotate = 0, 0, 0
	return g
end

local function levenberg_marquardt_offsets_levelling_each_guide_to_its_nearer_axis(
	base: Geom,
	frame: vector,
	guides: { { start: vector, stop: vector } }
): (number, number, number)
	local REG = REGULARISATION_KEEPING_AN_UNCONSTRAINED_OFFSET_SOLVABLE
	local g = without_the_manual_sliders_that_rendering_adds_on_top(base)
	local vertical = {}
	local any_vertical, any_horizontal = false, false
	for i, guide in guides do
		local dx, dy = r32(guide.stop.x - guide.start.x), r32(guide.stop.y - guide.start.y)
		vertical[i] = math.abs(dy) >= math.abs(dx)
		any_vertical = any_vertical or vertical[i]
		any_horizontal = any_horizontal or not vertical[i]
	end
	local keystone_is_determined = #guides > 1
	local active = { keystone_is_determined and any_vertical, keystone_is_determined and any_horizontal, true }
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
	for _ = 1, LEVENBERG_MARQUARDT_STEPS do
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
				xp[j] = math.min(xp[j] + FORWARD_DIFFERENCE_STEP, bounds[j][2])
				if xp[j] - x[j] < 1e-6 then
					xp[j] = math.max(x[j] - FORWARD_DIFFERENCE_STEP, bounds[j][1])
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

local function copy_open_to_set_and_its_writes(p: any): (any, Writes)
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

local function guided_offsets_solved_or_cleared_when_no_guide_is_shown(q: any, writes: Writes, ctx: Ctx, solve: boolean)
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
		v, h, r = levenberg_marquardt_offsets_levelling_each_guide_to_its_nearer_axis(geom(q, ctx), size_of(ctx.frame_pt), shown)
	end
	set(q, writes, "geometry", "guide_vertical", v)
	set(q, writes, "geometry", "guide_horizontal", h)
	set(q, writes, "geometry", "guide_rotate", r)
end

function hooks.inverse(p: Params, ctx: Ctx): (vector) -> vector
	local m = map_of(geom(p, ctx), size_of(ctx.frame_pt))
	return function(pt: vector): vector
		return inverse_map(m, pt)
	end
end

function hooks.forward(p: Params, ctx: Ctx): (vector) -> vector
	local m = map_of(geom(p, ctx), size_of(ctx.frame_pt))
	return function(pt: vector): vector
		return forward_map(m, pt)
	end
end

function hooks.bounds(p: Params, ctx: Ctx, frame: Rect): Rect
	local g = geom_with(p, FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN)
	local crop = effective_crop(g, pre_crop_frame(g, size_of(frame)))
	return { min = crop.min, max = crop.min + output_size(crop, corner_pin(g, crop)) }
end

local CORNER_HANDLES = table.freeze({ "tl", "tr", "br", "bl" })

function hooks.handles(p: Params, ctx: Ctx): { Handle }
	local g = geom_with(p, FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN)
	local r = effective_crop(g, pre_crop_frame(g, size_of(ctx.frame_pt)))
	local centre = vector.create(r32(r.min.x + r.max.x) * 0.5, r32(r.min.y + r.max.y) * 0.5)
	local handles: { Handle } = { { id = "rect", at = centre, shape = { rect = r } } }
	for i, at in crop_quad(g, r) do
		table.insert(handles, { id = CORNER_HANDLES[i], at = at, shape = "point" })
	end
	return handles
end

local CROP_SIDE_MIN_SHARE_OF_THE_SHORT_EDGE = r32(0.02)

local function crop_box_centred_at_keeping_its_size_inside_the_frame(r: Rect, pre: vector, at: vector): Writes
	local w, h = math.min(r32(r.max.x - r.min.x), pre.x), math.min(r32(r.max.y - r.min.y), pre.y)
	local x = math.clamp(r32(at.x - r32(w * 0.5)), 0, r32(pre.x - w))
	local y = math.clamp(r32(at.y - r32(h * 0.5)), 0, r32(pre.y - h))
	return { ["crop.rect"] = { min = vector.create(x, y), max = vector.create(x + w, y + h) } }
end

local function smallest_crop_side(pre: vector): number
	return math.max(r32(math.min(pre.x, pre.y) * CROP_SIDE_MIN_SHARE_OF_THE_SHORT_EDGE), r32(1e-3))
end

local function moved_as_far_as_the_quad_stays_convex(quad: Quad, i: number, to: vector, clearance: number): vector
	local from = quad[i]
	local following, opposite, preceding = quad[i % 4 + 1], quad[(i + 1) % 4 + 1], quad[(i + 2) % 4 + 1]
	local lines_to_stay_right_of = { { following, opposite }, { opposite, preceding }, { following, preceding } }
	local share = 1
	for _, line in lines_to_stay_right_of do
		local a, b = line[1], line[2]
		local along = vector.normalize(b - a)
		local before, after = cross2(along, from - a), cross2(along, to - a)
		if after < clearance and after < before then
			share = math.min(share, math.max((before - clearance) / (before - after), 0))
		end
	end
	return from + (to - from) * share
end

local function corner_dragged_on_its_own(g: Geom, crop: Rect, pre: vector, i: number, at: vector): Writes
	local quad = crop_quad(g, crop)
	local inside_the_frame = vector.create(math.clamp(at.x, 0, pre.x), math.clamp(at.y, 0, pre.y))
	quad[i] = moved_as_far_as_the_quad_stays_convex(quad, i, inside_the_frame, smallest_crop_side(pre))
	local lo, hi = vector.min(table.unpack(quad)), vector.max(table.unpack(quad))
	local size = hi - lo
	local within_the_rect: Quad = {}
	for n, corner in quad do
		within_the_rect[n] = vector.create((corner.x - lo.x) / size.x, (corner.y - lo.y) / size.y)
	end
	return { ["crop.rect"] = { min = lo, max = hi }, ["crop.corners"] = corners_by_key(within_the_rect) }
end

function hooks.drag(p: Params, ctx: Ctx, id: string, at: vector): Writes?
	local g = geom_with(p, FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN)
	local pre = pre_crop_frame(g, size_of(ctx.frame_pt))
	local r = effective_crop(g, pre)
	if not p.crop then
		return nil
	end
	if id == "rect" then
		return crop_box_centred_at_keeping_its_size_inside_the_frame(r, pre, at)
	end
	local corner = table.find(CORNER_HANDLES, id)
	if corner and g.crop_aspect == ASPECT_PERSPECTIVE then
		return corner_dragged_on_its_own(g, r, pre, corner, at)
	end
	local opposite_corner, sx, sy
	if id == "tl" then
		opposite_corner, sx, sy = r.max, -1, -1
	elseif id == "tr" then
		opposite_corner, sx, sy = vector.create(r.min.x, r.max.y), 1, -1
	elseif id == "br" then
		opposite_corner, sx, sy = r.min, 1, 1
	elseif id == "bl" then
		opposite_corner, sx, sy = vector.create(r.max.x, r.min.y), -1, 1
	else
		return nil
	end
	local max_w = math.max(if sx > 0 then r32(pre.x - opposite_corner.x) else opposite_corner.x, r32(1e-4))
	local max_h = math.max(if sy > 0 then r32(pre.y - opposite_corner.y) else opposite_corner.y, r32(1e-4))
	local min_side = smallest_crop_side(pre)
	local w = math.clamp(r32(r32(at.x - opposite_corner.x) * sx), math.min(min_side, max_w), max_w)
	local h = math.clamp(r32(r32(at.y - opposite_corner.y) * sy), math.min(min_side, max_h), max_h)
	local ar = preset_width_over_height(g.crop_aspect, g.orientation, pre)
	if ar then
		local t_max = math.min(r32(max_w / ar), max_h)
		local t_min = math.min(math.max(r32(min_side / ar), min_side), t_max)
		local t = math.clamp(r32(r32(r32(w * ar) + h) / r32(r32(ar * ar) + 1)), t_min, t_max)
		w, h = r32(t * ar), t
	end
	local other = vector.create(opposite_corner.x + sx * w, opposite_corner.y + sy * h)
	return { ["crop.rect"] = { min = vector.min(opposite_corner, other), max = vector.max(opposite_corner, other) } }
end

local GEOMETRY_CHANGES_THAT_CAN_UNCOVER_THE_CROP = table.freeze({
	["geometry.distortion"] = true,
	["geometry.vertical"] = true,
	["geometry.horizontal"] = true,
	["geometry.rotate"] = true,
	["geometry.aspect"] = true,
	["geometry.offset_x"] = true,
	["geometry.offset_y"] = true,
	["geometry.guides"] = true,
})

local function full_frame_crop_rect(): Rect
	local every_frame_fits_in_one_long_edge = { min = vector.create(0, 0), max = vector.create(1, 1) }
	return every_frame_fits_in_one_long_edge
end

local FULL_FRAME_NOISE = r32(1e-5)

local function a_crop_covering_the_whole_frame_is_at_its_default(q: any, writes: Writes, frame: vector)
	local g = geom_with(q, FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN)
	local pre = pre_crop_frame(g, frame)
	local noise = r32(FULL_FRAME_NOISE * math.max(pre.x, pre.y))
	local lo, hi = g.crop_min, g.crop_max
	if lo.x <= noise and lo.y <= noise and hi.x >= r32(pre.x - noise) and hi.y >= r32(pre.y - noise) then
		set(q, writes, "crop", "rect", full_frame_crop_rect())
	end
end

local function the_first_guide_zeroes_the_manual_sliders(q: any, writes: Writes, path: string, was: any?)
	local first_guide = path == "geometry.guides" and (was == nil or #was == 0) and #stored_guides(q) > 0
	if not (first_guide and q.geometry) then
		return
	end
	set(q, writes, "geometry", "vertical", 0)
	set(q, writes, "geometry", "horizontal", 0)
	set(q, writes, "geometry", "rotate", 0)
	if q.crop then
		set(q, writes, "crop", "straighten", 0)
	end
end

local function straighten_shows_geometry_rotate(q: any, writes: Writes, path: string)
	local crop, geo = q.crop, q.geometry
	if (path == "crop" or path == "crop.straighten") and geo then
		set(q, writes, "geometry", "rotate", float(crop, "straighten", 0))
	elseif (path == "geometry" or path == "geometry.rotate") and crop then
		set(q, writes, "crop", "straighten", float(geo, "rotate", 0))
	end
end

local function mirrored_span(lo: number, hi: number, extent: number): (number, number)
	local frames_the_full_extent_so_the_content_is_the_same = lo <= 0 and hi >= extent
	if frames_the_full_extent_so_the_content_is_the_same then
		return lo, hi
	end
	local a, b = math.clamp(lo, 0, extent), math.clamp(hi, 0, extent)
	return extent - b, extent - a
end

local function mirrored_corners(quad: Quad, left_to_right: boolean): Quad
	local tl, tr, br, bl = table.unpack(quad)
	local function mirrored(at: vector): vector
		return if left_to_right then vector.create(1 - at.x, at.y) else vector.create(at.x, 1 - at.y)
	end
	local swapped = if left_to_right then { tr, tl, bl, br } else { bl, br, tr, tl }
	for i, at in swapped do
		swapped[i] = mirrored(at)
	end
	return swapped
end

local function a_flip_mirrors_the_crop_so_the_same_content_stays_framed(q: any, writes: Writes, path: string, frame: vector)
	local g = geom_with(q, FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN)
	local pre = pre_crop_frame(g, frame)
	local lo, hi = g.crop_min, g.crop_max
	if path == "crop.flip_h" then
		local x0, x1 = mirrored_span(lo.x, hi.x, pre.x)
		lo, hi = vector.create(x0, lo.y), vector.create(x1, hi.y)
	else
		local y0, y1 = mirrored_span(lo.y, hi.y, pre.y)
		lo, hi = vector.create(lo.x, y0), vector.create(hi.x, y1)
	end
	set(q, writes, "crop", "rect", { min = lo, max = hi })
	set(q, writes, "crop", "corners", corners_by_key(mirrored_corners(g.crop_corners, path == "crop.flip_h")))
end

local function constrain_crop_keeps_scale_at_the_fit(q: any, writes: Writes, path: string, ctx: Ctx)
	local geo = q.geometry
	local constrain = geo.constrain ~= false
	if path == "geometry.constrain" then
		set(q, writes, "geometry", "scale", if constrain then (smallest_covering_scale_and_whether_it_covers(q, ctx)) else 100)
		set(q, writes, "geometry", "scale_manual", false)
	elseif path == "geometry.scale" then
		local sc = float(geo, "scale", 100)
		local manual = sc ~= 100
		set(q, writes, "geometry", "scale_manual", manual)
		if not manual and constrain then
			set(q, writes, "geometry", "scale", (smallest_covering_scale_and_whether_it_covers(q, ctx)))
		elseif manual and constrain and sc < (smallest_covering_scale_and_whether_it_covers(q, ctx)) then
			local lowered_below_the_fit_by_hand_turns_it_off = false
			set(q, writes, "geometry", "constrain", lowered_below_the_fit_by_hand_turns_it_off)
		end
	elseif path == "crop.rect" then
		local written_in_the_crop_view_which_shows_the_photo_at_100_percent = constrain and float(geo, "scale", 100) > 100
		if written_in_the_crop_view_which_shows_the_photo_at_100_percent then
			set(q, writes, "geometry", "scale", 100)
			set(q, writes, "geometry", "scale_manual", false)
		end
	elseif constrain and GEOMETRY_CHANGES_THAT_CAN_UNCOVER_THE_CROP[path] then
		local scale, covered = smallest_covering_scale_and_whether_it_covers(q, ctx)
		set(q, writes, "geometry", "scale", scale)
		set(q, writes, "geometry", "scale_manual", false)
		if not covered then
			set(q, writes, "geometry", "constrain", false)
		end
	end
end

function hooks.on_change(p: Params, ctx: Ctx, path: string, was: any?): Writes?
	local frame = size_of(ctx.frame_pt)
	local q, writes = copy_open_to_set_and_its_writes(p)
	the_first_guide_zeroes_the_manual_sliders(q, writes, path, was)
	straighten_shows_geometry_rotate(q, writes, path)
	if path == "geometry" then
		return writes
	elseif path == "crop.rotate90" and q.crop then
		local the_rect_lived_in_the_old_orientation = full_frame_crop_rect()
		set(q, writes, "crop", "rect", the_rect_lived_in_the_old_orientation)
		set(q, writes, "crop", "corners", corners_by_key(CORNERS_OF_THE_RECT))
	elseif (path == "crop.flip_h" or path == "crop.flip_v") and q.crop then
		a_flip_mirrors_the_crop_so_the_same_content_stays_framed(q, writes, path, frame)
	elseif path == "crop.rect" and q.crop then
		a_crop_covering_the_whole_frame_is_at_its_default(q, writes, frame)
	end
	local only_the_guides_and_distortion_before_the_keystone_move_where_a_guide_lands =
		path == "geometry.guides" or path == "geometry.distortion"
	guided_offsets_solved_or_cleared_when_no_guide_is_shown(
		q,
		writes,
		ctx,
		only_the_guides_and_distortion_before_the_keystone_move_where_a_guide_lands
	)
	if q.geometry then
		constrain_crop_keeps_scale_at_the_fit(q, writes, path, ctx)
	end
	return writes
end

local function zoomed_by_constrain(p: any): boolean
	local geo = p.geometry
	return geo ~= nil and geo.constrain ~= false and float(geo, "scale", PERCENT) > PERCENT
end

local function the_constrain_zoom_undone(q: any, writes: Writes)
	if zoomed_by_constrain(q) then
		set(q, writes, "geometry", "scale", PERCENT)
		set(q, writes, "geometry", "scale_manual", false)
	end
end

function hooks.uncropped(p: Params): Writes
	local q, writes = copy_open_to_set_and_its_writes(p)
	the_constrain_zoom_undone(q, writes)
	if q.crop then
		set(q, writes, "crop", "rect", full_frame_crop_rect())
		set(q, writes, "crop", "aspect", ASPECT_KEYS[ASPECT_FREE + 1])
	end
	return writes
end

local function shift_into(lo: number, hi: number, extent: number): number
	if lo < 0 then
		return -lo
	elseif hi > extent then
		return r32(extent - hi)
	end
	return 0
end

function hooks.cropping(p: Params, ctx: Ctx): Writes?
	if not (p.crop and zoomed_by_constrain(p)) then
		return nil
	end
	local g = geom_with(p, FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN)
	local q, writes = copy_open_to_set_and_its_writes(p)
	the_constrain_zoom_undone(q, writes)
	local frame = size_of(ctx.frame_pt)
	local pre = pre_crop_frame(g, frame)
	local crop = effective_crop(g, pre)
	local d = math.max(frame.x, frame.y)
	local scale_pivot = vector.create(
		r32(frame.x * 0.5) + r32(r32(g.offset_x / OFFSET_PERCENT_PER_LONG_EDGE) * d),
		r32(frame.y * 0.5) + r32(r32(g.offset_y / OFFSET_PERCENT_PER_LONG_EDGE) * d)
	)
	local at = fwd_rotate90(scale_pivot, frame, g.rotate90)
	if g.flip_h then
		at = vector.create(r32(pre.x - at.x), at.y)
	end
	if g.flip_v then
		at = vector.create(at.x, r32(pre.y - at.y))
	end
	local k = r32(PERCENT / g.scale)
	local function towards_the_pivot(x: vector): vector
		return vector.create(at.x + r32(r32(x.x - at.x) * k), at.y + r32(r32(x.y - at.y) * k))
	end
	local lo, hi = towards_the_pivot(crop.min), towards_the_pivot(crop.max)
	local shift = vector.create(shift_into(lo.x, hi.x, pre.x), shift_into(lo.y, hi.y, pre.y))
	set(q, writes, "crop", "rect", { min = lo + shift, max = hi + shift })
	return writes
end

function hooks.cropped(p: Params, ctx: Ctx): Writes?
	local geo = p.geometry
	if not geo or geo.constrain == false then
		return nil
	end
	if covers_crop(geom(p, ctx), size_of(ctx.frame_pt), ctx.lens_warp) then
		return nil
	end
	local the_crop_chosen_uncovers_the_frame_so_constrain_lets_go = false
	return { ["geometry.constrain"] = the_crop_chosen_uncovers_the_frame_so_constrain_lets_go }
end

function hooks.on_ctx_change(p: Params, ctx: Ctx): Writes?
	local geo = p.geometry
	if not geo or geo.constrain == false then
		return nil
	end
	local q, writes = copy_open_to_set_and_its_writes(p)
	local scale_chosen_by_hand = if geo.scale_manual then float(geo, "scale", PERCENT) else nil
	local fit, covered = smallest_covering_scale_and_whether_it_covers(q, ctx)
	set(q, writes, "geometry", "scale", fit)
	set(q, writes, "geometry", "scale_manual", false)
	if not covered then
		set(q, writes, "geometry", "constrain", false)
	elseif scale_chosen_by_hand and fit < scale_chosen_by_hand then
		set(q, writes, "geometry", "scale", scale_chosen_by_hand)
		set(q, writes, "geometry", "scale_manual", true)
	end
	return writes
end

function hooks.fill_blocked(p: Params, ctx: Ctx): string?
	local geo = p.geometry
	if not geo or geo.constrain ~= false then
		return nil
	end
	local at_the_largest_scale = table.clone(geom(p, ctx))
	at_the_largest_scale.scale = SCALE_PERCENT_MAX
	if covers_crop(at_the_largest_scale, size_of(ctx.frame_pt), ctx.lens_warp) then
		return nil
	end
	return "Can't fill the crop at these settings"
end

function hooks.framings(p: Params, ctx: Ctx): { [string]: Framing }
	local g = geom_with(p, FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN)
	local pre = pre_crop_frame(g, size_of(ctx.frame_pt))
	local out: { [string]: Framing } = {}
	for i, key in ASPECT_KEYS do
		out[key] = {
			width_over_height = preset_width_over_height(i - 1, g.orientation, pre),
			landscape = frames_landscape(g.orientation, pre),
		}
	end
	return out
end

local function geometry_but_straighten_and_constrain_is_untouched(p: any): boolean
	local g = geom_with(p, FOCAL_IN_LONG_EDGES_WHEN_THE_LENS_IS_UNKNOWN)
	return g.distortion == 0
		and total_vertical(g) == 0
		and total_horizontal(g) == 0
		and g.aspect == 0
		and g.offset_x == 0
		and g.offset_y == 0
		and #stored_guides(p) == 0
		and not g.scale_manual
end

local function clamped_float(t: any, key: string, default: number, param: string): number
	return prism.clamped(param, float(t, key, default))
end

local function v1_groups_become_crop_and_geometry_constrained_like_v1s_auto_crop(p: any): Writes
	local crop, rot, persp = p.crop or {}, p.rotate or {}, p.perspective or {}
	local aspect = math.min(enum_index_from_key_or_unnamed_saved_index(crop.aspect, ASPECTS) or 0, 7)
	local orientation = if bool(crop, "portrait", false) then 2 elseif aspect >= 2 then 1 else 0
	local rotate = math.clamp(r32(float(rot, "straighten", 0) + float(persp, "rotate", 0)), -45, 45)
	local turns = math.min(enum_index_from_key_or_unnamed_saved_index(rot.rotate90, TURNS) or 0, 3)
	return {
		crop = {
			rect = if type(crop.rect) == "table" then crop.rect else full_frame_crop_rect(),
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
			scale = math.clamp(float(persp, "scale", 100), SCALE_PERCENT_MIN, SCALE_PERCENT_MAX),
			offset_x = clamped_float(persp, "offset_x", 0, "geometry.offset_x"),
			offset_y = clamped_float(persp, "offset_y", 0, "geometry.offset_y"),
		},
	}
end

local function v2_constrain_moves_from_crop_to_geometry(p: any): Writes?
	if not p.geometry then
		return nil
	end
	return { ["geometry.constrain"] = (p.crop and p.crop.constrain) == true }
end

local function v3_gains_the_hidden_fields_no_saved_edit_had(p: any): Writes?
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
end

local function v4_guides_are_all_shown(p: any): Writes?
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
end

local function v5_constrained_an_untouched_geometry_whatever_constrain_said(p: any): Writes?
	if not p.geometry then
		return nil
	end
	return { ["geometry.constrain"] = geometry_but_straighten_and_constrain_is_untouched(p) or p.geometry.constrain == true }
end

local function v6_a_rect_covering_every_frame_is_the_full_frame_default(p: any): Writes?
	local rect = p.crop and p.crop.rect
	if type(rect) ~= "table" then
		return nil
	end
	if rect.min == nil or rect.max == nil then
		return { ["crop.rect"] = full_frame_crop_rect() }
	end
	local covers_every_frame = rect.min.x <= 0 and rect.min.y <= 0 and rect.max.x >= 1 and rect.max.y >= 1
	return if covers_every_frame then { ["crop.rect"] = full_frame_crop_rect() } else nil
end

local function v7_crops_had_the_corners_of_their_rect(p: any): Writes?
	return if p.crop then { ["crop.corners"] = corners_by_key(CORNERS_OF_THE_RECT) } else nil
end

hooks.migrate = {
	[1] = v1_groups_become_crop_and_geometry_constrained_like_v1s_auto_crop,
	[2] = v2_constrain_moves_from_crop_to_geometry,
	[3] = v3_gains_the_hidden_fields_no_saved_edit_had,
	[4] = v4_guides_are_all_shown,
	[5] = v5_constrained_an_untouched_geometry_whatever_constrain_said,
	[6] = v6_a_rect_covering_every_frame_is_the_full_frame_default,
	[7] = v7_crops_had_the_corners_of_their_rect,
}

return hooks
