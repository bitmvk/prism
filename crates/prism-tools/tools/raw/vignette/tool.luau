--!strict
-- builtin.raw.vignette (Lens Corrections): which parts of the file's lens warp the develop
-- applies, the vignetting correction its shader divides photosites by, and the panel's line
-- naming where that correction comes from.
--
-- The correction comes from the first source that has one:
-- 1. the file's own shading gains (`ctx.shading`, a DNG GainMap or a maker note table), one
--    grid per CFA position, applied as they are;
-- 2. the lens profile from the app's lens database (`ctx.lens_profile`), a radial falloff;
-- 3. an estimate from the photo itself (`estimate` below), a radial falloff too.
-- A radial falloff is `c(r) = 1 + k1 r² + k2 r⁴ + k3 r⁶` around the frame centre, r = 1 at
-- the corners. The probe hands it to the shader as `core_probe()`: `stat.w` is the mode (0
-- none, 1 radial with `stat.xyz` = k, 2 gain grids in `core_probe_data`).
--
-- Held to the Rust hooks they replaced by crates/prism-tools/src/conformance.rs: each f32
-- step is rounded (`r32`) in Rust's order, the least-squares fit is in doubles like Rust's.

type Params = { vignetting: boolean, distortion: boolean, chromatic_aberration: boolean }

local hooks: Hooks<Params> = {}

-- `x` rounded to the nearest f32 (a vector's components are f32): `prism.f32`, without the
-- call into the app, for the per-pixel loops.
local function r32(x: number): number
	return vector.create(x, 0, 0).x
end

-- The gains a correction may apply. Sources whose gains leave this range aren't used (not
-- clamped), so the shader applies them unchanged.
local GAIN_MIN, GAIN_MAX = 0.25, 8
-- Numbers per grid header in the probe data.
local GRID_HEADER = 7
-- The most probe data numbers.
local MAX_DATA = 65536
-- The largest correction an estimate may apply at the corners (1 EV).
local MAX_ESTIMATE_GAIN = 2

-- A switch; a param the instance lacks is on (its default).
local function on(v: boolean?): boolean
	return v ~= false
end

-- `c(r)` for falloff `k`, in f32.
local function falloff_at(k: { number }, r: number): number
	local r2 = r32(r * r)
	return r32(1 + r32(r2 * r32(k[1] + r32(r2 * r32(k[2] + r32(r2 * k[3]))))))
end

-- Whether the falloff keeps its gain 1 / c(r) within the gain range, centre to corners.
local function radial_in_range(k: { number }): boolean
	for i = 0, 64 do
		local c = falloff_at(k, r32(i / 64))
		local gain = r32(1 / c)
		if not (c > 0 and gain >= GAIN_MIN and gain <= GAIN_MAX) then
			return false
		end
	end
	return true
end

-- The shading gains as probe data for the shader, or nil when they aren't a usable
-- correction (no grids, a gain outside the range, too large): `period w, period h`, then
-- per grid (row-major over the period) `columns, rows, origin u, origin v, spacing u,
-- spacing v, offset of its gains`, then the gains.
local function encode_gain_map(g: Shading): { number }?
	local pw, ph = g.period.x, g.period.y
	local cells = pw * ph
	if cells == 0 or #g.grids ~= cells then
		return nil
	end
	local out = { pw, ph }
	local offset = 2 + GRID_HEADER * cells
	for _, grid in g.grids do
		local nx, ny = grid.points.x, grid.points.y
		if nx == 0 or ny == 0 or #grid.gains ~= nx * ny then
			return nil
		end
		for _, v in { nx, ny, grid.origin.x, grid.origin.y, grid.spacing.x, grid.spacing.y, offset } do
			table.insert(out, v)
		end
		offset += #grid.gains
	end
	for _, grid in g.grids do
		for _, v in grid.gains do
			if not (v >= GAIN_MIN and v <= GAIN_MAX) then
				return nil
			end
			table.insert(out, v)
		end
	end
	return if #out <= MAX_DATA then out else nil
end

-- The lens profile's falloff, when its gains stay within the range.
local function profile_k(ctx: Ctx): { number }?
	local p = ctx.lens_profile
	if not p then
		return nil
	end
	local k = { p.k.x, p.k.y, p.k.z }
	return if radial_in_range(k) then k else nil
end

-- The middle value of `v` (sorted in place, -0 before 0 as Rust's `total_cmp` has it).
local function median(v: { number }): number
	table.sort(v, function(a: number, b: number): boolean
		return a < b or (a == 0 and b == 0 and 1 / a < 0 and 1 / b > 0)
	end)
	local n = #v
	if n % 2 == 1 then
		return v[n // 2 + 1]
	end
	return r32(0.5 * r32(v[n // 2] + v[n // 2 + 1]))
end

-- Least-squares `k` for `c(r) - 1 = k1 r² + k2 r⁴ + k3 r⁶` over `{r, c, weight}` samples,
-- with the first `terms` coefficients (the rest 0), in doubles; nil when singular.
local function fit(samples: { { number } }, terms: number): { number }?
	local a = { { 0, 0, 0 }, { 0, 0, 0 }, { 0, 0, 0 } }
	local b = { 0, 0, 0 }
	for _, s in samples do
		local r, c, w = s[1], s[2], s[3]
		local r2 = r32(r * r)
		local basis = { r2, r2 * r2, r2 * r2 * r2 }
		for i = 1, terms do
			b[i] += w * basis[i] * (c - 1)
			for j = 1, terms do
				a[i][j] += w * basis[i] * basis[j]
			end
		end
	end
	-- Gaussian elimination with partial pivoting (the last of equal pivots, as Rust's
	-- `max_by`).
	for col = 1, terms do
		local piv = col
		for i = col + 1, terms do
			if math.abs(a[i][col]) >= math.abs(a[piv][col]) then
				piv = i
			end
		end
		if math.abs(a[piv][col]) < 1e-12 then
			return nil
		end
		a[col], a[piv] = a[piv], a[col]
		b[col], b[piv] = b[piv], b[col]
		for row = 1, terms do
			if row ~= col then
				local f = a[row][col] / a[col][col]
				local pivot_row = table.clone(a[col])
				for j = 1, terms do
					a[row][j] -= f * pivot_row[j]
				end
				b[row] -= f * b[col]
			end
		end
	end
	local k = { 0, 0, 0 }
	for i = 1, terms do
		k[i] = r32(b[i] / a[i][i])
		if k[i] ~= k[i] or math.abs(k[i]) == math.huge then
			return nil
		end
	end
	return k
end

-- A falloff that only brightens (never darkens) towards the edges, by at most 1 / floor.
local function plausible(k: { number }, floor: number): boolean
	local prev = r32(1 + r32(1e-3))
	for i = 0, 20 do
		local c = falloff_at(k, r32(i / 20))
		if not (c <= r32(prev + r32(1e-3)) and c >= floor) then
			return false
		end
		prev = c
	end
	return true
end

local C_R, C_G, C_B = r32(0.2126), r32(0.7152), r32(0.0722)
local DARK, CLIPPED = r32(1e-3), r32(0.98)
local PI, TAU = r32(math.pi), r32(2 * math.pi)
local RINGS, SECTORS = 8, 16

-- Estimates the falloff from the small linear RGB frame, using the radial gradient symmetry
-- of natural scenes: without vignetting, log brightness changes along rays from the centre
-- are as often positive as negative, so a consistent negative median slope is lens falloff.
-- The median is taken per ring and angular sector, then across sectors, and only the part
-- of the slope that exceeds the sectors' disagreement counts. Scene gradients (sky, a lit
-- wall) push sectors apart and so cancel themselves. Nil when the photo shows no consistent
-- falloff.
local function estimate(img: Image): { number }?
	local w, h = img:size()
	if w < 16 or h < 16 then
		return nil
	end
	-- Log luminance, unusable pixels (black, clipped) NaN, then a 3×3 box blur.
	local lum = table.create(w * h, 0 / 0)
	for y, row in img:rows() do
		for x = 0, w - 1 do
			local o = x * 16
			local r, g, b = buffer.readf32(row, o), buffer.readf32(row, o + 4), buffer.readf32(row, o + 8)
			local lum_y = r32(r32(r32(C_R * r) + r32(C_G * g)) + r32(C_B * b))
			-- f32::max: a NaN side gives the other.
			local m = r
			if m ~= m or g > m then
				m = g
			end
			if m ~= m or b > m then
				m = b
			end
			if lum_y > DARK and m < CLIPPED then
				lum[y * w + x + 1] = r32(math.log(lum_y))
			end
		end
	end
	local smooth = table.create(w * h, 0 / 0)
	for y = 1, h - 2 do
		for x = 1, w - 2 do
			local s = 0
			for dy = -1, 1 do
				local base = (y + dy) * w + x + 1
				for dx = -1, 1 do
					s = r32(s + lum[base + dx])
				end
			end
			smooth[y * w + x + 1] = r32(s / 9)
		end
	end
	local fw, fh = w, h
	local half_diag = r32(0.5 * r32(math.sqrt(r32(fw * fw + fh * fh))))
	local cells: { { number } } = table.create(RINGS * SECTORS)
	for i = 1, RINGS * SECTORS do
		cells[i] = {}
	end
	-- Slopes per direction (horizontal, vertical, diagonal) in a radius band every
	-- direction reaches, for the isotropy check below.
	local band_lo, band_hi = r32(0.2), r32(r32(math.min(fw, fh) * 0.5) / half_diag)
	local by_dir: { { number } } = { {}, {}, {} }
	local diag, near = r32(0.414), r32(0.08)
	local half_w, half_h = r32(fw * 0.5), r32(fh * 0.5)
	for y = 2, h - 3 do
		for x = 2, w - 3 do
			local i = y * w + x + 1
			local gx = r32(r32(smooth[i + 1] - smooth[i - 1]) * 0.5)
			local gy = r32(r32(smooth[i + w] - smooth[i - w]) * 0.5)
			if gx - gx ~= 0 or gy - gy ~= 0 then
				continue
			end
			local dx, dy = r32(x + 0.5 - half_w), r32(y + 0.5 - half_h)
			local d = r32(math.sqrt(r32(r32(dx * dx) + r32(dy * dy))))
			local r = r32(d / half_diag)
			if r < near then
				continue
			end
			-- Slope of log brightness per unit r.
			local radial = r32(r32(r32(r32(gx * dx) + r32(gy * dy)) / d) * half_diag)
			local ring = math.min(math.floor(r32(r * RINGS)), RINGS - 1)
			local angle = r32(r32(math.atan2(dy, dx)) + PI)
			local sector = math.min(math.floor(r32(r32(angle / TAU) * SECTORS)), SECTORS - 1)
			table.insert(cells[ring * SECTORS + sector + 1], radial)
			if r >= band_lo and r <= band_hi then
				local ax, ay = math.abs(dx), math.abs(dy)
				local dir = if ay < r32(ax * diag) then 1 elseif ax < r32(ay * diag) then 2 else 3
				table.insert(by_dir[dir], radial)
			end
		end
	end
	-- Per ring: the median over sectors of the sector medians (scene structure on one side
	-- cancels), shrunk by the sectors' spread. The innermost ring is too close to the centre
	-- for a direction and counts as flat.
	local slopes: { number | false } = table.create(RINGS, false)
	slopes[1] = 0
	local known = 1
	for ring = 1, RINGS - 1 do
		local v = {}
		for sector = 1, SECTORS do
			local c = cells[ring * SECTORS + sector]
			if #c >= 6 then
				table.insert(v, median(c))
			end
		end
		if #v >= SECTORS // 2 then
			local m = median(v)
			local dev = table.create(#v)
			for i, x in v do
				dev[i] = math.abs(r32(x - m))
			end
			local spread = median(dev)
			local sign = if m > 0 or (m == 0 and 1 / m > 0) then 1 else -1
			slopes[ring + 1] = sign * math.max(r32(math.abs(m) - r32(0.25 * spread)), 0)
			known += 1
		end
	end
	if known < 4 or #by_dir[1] < 30 or #by_dir[2] < 30 or #by_dir[3] < 30 then
		return nil
	end
	-- Isotropy: a lens darkens every direction alike; a horizon band or a lit wall doesn't.
	-- The weakest direction's falloff over the strongest scales the correction (none below
	-- 1/2, full above 4/5).
	local strongest, weakest = 0, 3.4028234663852886e38
	for _, d in by_dir do
		local fall = math.max(-median(d), 0)
		strongest = math.max(strongest, fall)
		weakest = math.min(weakest, fall)
	end
	if strongest <= 0 then
		return nil
	end
	local confidence = math.clamp(r32(r32(r32(weakest / strongest) - r32(0.4)) / r32(0.3)), 0, 1)
	-- Integrate the slope from the centre outwards: log c(r) at each ring's outer edge.
	-- Rings without data (a frame's corners only reach the last ring) keep the last slope.
	local samples: { { number } } = {}
	local log_c, last = 0, 0
	for ring = 1, RINGS do
		local slope = slopes[ring]
		if slope then
			last = slope
		end
		-- Lens falloff never brightens outwards: positive slopes are scene content.
		log_c = r32(log_c + r32(r32(confidence * math.min(last, 0)) / RINGS))
		table.insert(samples, { ring / RINGS, r32(math.exp(log_c)), 1 })
	end
	table.insert(samples, { 0, 1, 1 })
	if samples[RINGS][2] > r32(0.97) then
		return nil
	end
	local k = fit(samples, 2)
	if not k then
		return nil
	end
	if not plausible(k, 1 / MAX_ESTIMATE_GAIN) then
		-- A shape the polynomial can't follow monotonically: fall back to r² alone.
		local k1 = fit(samples, 1)
		if not k1 then
			return nil
		end
		k1 = { math.max(k1[1], 1 / MAX_ESTIMATE_GAIN - 1), 0, 0 }
		return if plausible(k1, r32(1 / MAX_ESTIMATE_GAIN - r32(1e-3))) then k1 else nil
	end
	return k
end

-- The file's gains or the lens profile need no frame: it is only developed for an estimate.
function hooks.probe_needed(p: Params, ctx: Ctx): boolean
	return on(p.vignetting) and not (ctx.shading and encode_gain_map(ctx.shading)) and not profile_k(ctx)
end

function hooks.probe(p: Params, ctx: Ctx, img: Image?): ({ number }, { number }?)
	if not on(p.vignetting) then
		return { 0 }
	end
	local data = ctx.shading and encode_gain_map(ctx.shading)
	if data then
		return { 0, 0, 0, 2 }, data
	end
	local k = profile_k(ctx) or (img and estimate(img))
	if not k then
		return { 0 }
	end
	return { k[1], k[2], k[3], 1 }
end

-- The panel's status line: where the vignetting correction comes from. On the estimate's
-- path it needs the probe: nil while that isn't computed (the panel keeps its last line),
-- "Unavailable" when the estimate found no falloff. With Vignetting off the probe holds no
-- correction, so it isn't read.
function hooks.status(p: Params, ctx: Ctx, probe: { number }?): string?
	if ctx.shading and encode_gain_map(ctx.shading) then
		return "Camera data"
	end
	local profile = ctx.lens_profile
	if profile and profile_k(ctx) then
		return "Lens profile: " .. profile.lens .. (if profile.imported then " (imported)" else "")
	end
	if not on(p.vignetting) then
		return "Estimated"
	end
	if not probe then
		return nil
	end
	return if probe[4] == 0 then "Unavailable" else "Estimated"
end

-- The parts of the file's lens warp the develop applies.
function hooks.lens_warp(p: Params): { distortion: boolean, chromatic_aberration: boolean }
	return { distortion = on(p.distortion), chromatic_aberration = on(p.chromatic_aberration) }
end

-- With Vignetting off the tool only drives the lens warp: its pixels are unchanged.
function hooks.identity(p: Params): boolean
	return not on(p.vignetting)
end

-- v1 → v2: instances saved before distortion and chromatic aberration correction existed
-- keep correcting vignetting only, so old edits (crops, masks) don't move.
function hooks.migrate(from: number, p: any): Params
	if from < 2 then
		p.vignetting, p.distortion, p.chromatic_aberration = true, false, false
	end
	return p
end

return hooks
