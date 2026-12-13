--!strict
type Params = { vignetting: boolean, distortion: boolean, chromatic_aberration: boolean }

local hooks: Hooks<Params> = {}

local function r32(x: number): number
	return vector.create(x, 0, 0).x
end

local PROBE_MODE = table.freeze({ none = 0, radial = 1, gain_grids = 2 })
local NO_CORRECTION = table.freeze({ PROBE_MODE.none })
local USABLE_GAIN = table.freeze({ min = 0.25, max = 8 })
local NUMBERS_PER_GRID_HEADER = 7
local PERIOD_NUMBERS = 2
local PROBE_DATA_MAX_NUMBERS = 65536
local RADIAL_GAIN_CHECKS_FROM_CENTRE_TO_CORNER = 64
local ESTIMATE_GAIN_AT_THE_CORNERS_MAX = 2
local SINGULAR_PIVOT_BELOW = 1e-12

local function switched_on(v: boolean?): boolean
	local absent_means_its_default_on = v == nil
	return absent_means_its_default_on or v == true
end

local function radial_falloff_at(k: { number }, r: number): number
	local r2 = r32(r * r)
	return r32(1 + r32(r2 * r32(k[1] + r32(r2 * r32(k[2] + r32(r2 * k[3]))))))
end

local function radial_gain_stays_usable(k: { number }): boolean
	local steps = RADIAL_GAIN_CHECKS_FROM_CENTRE_TO_CORNER
	for i = 0, steps do
		local c = radial_falloff_at(k, r32(i / steps))
		local gain = r32(1 / c)
		if not (c > 0 and gain >= USABLE_GAIN.min and gain <= USABLE_GAIN.max) then
			return false
		end
	end
	return true
end

local function gain_grids_as_probe_data_unless_unusable(g: Shading): { number }?
	local out = { g.period.x, g.period.y }
	local offset_of_gains = PERIOD_NUMBERS + NUMBERS_PER_GRID_HEADER * #g.grids
	for _, grid in g.grids do
		local header = {
			grid.points.x,
			grid.points.y,
			grid.origin.x,
			grid.origin.y,
			grid.spacing.x,
			grid.spacing.y,
			offset_of_gains,
		}
		assert(#header == NUMBERS_PER_GRID_HEADER, "the shader reads a fixed grid header")
		for _, v in header do
			table.insert(out, v)
		end
		offset_of_gains += #grid.gains
	end
	for _, grid in g.grids do
		for _, v in grid.gains do
			if not (v >= USABLE_GAIN.min and v <= USABLE_GAIN.max) then
				return nil
			end
			table.insert(out, v)
		end
	end
	return if #out <= PROBE_DATA_MAX_NUMBERS then out else nil
end

local function usable_lens_profile_falloff(ctx: Ctx): { number }?
	local p = ctx.lens_profile
	if not p then
		return nil
	end
	local k = { p.k.x, p.k.y, p.k.z }
	return if radial_gain_stays_usable(k) then k else nil
end

local function negative_zero_first(a: number, b: number): boolean
	return a < b or (a == 0 and b == 0 and 1 / a < 0 and 1 / b > 0)
end

local function kth_in_place(v: { number }, k: number): number
	local lo, hi = 1, #v
	while lo < hi do
		local pivot = v[(lo + hi) // 2]
		local i, j = lo, hi
		while i <= j do
			while negative_zero_first(v[i], pivot) do
				i += 1
			end
			while negative_zero_first(pivot, v[j]) do
				j -= 1
			end
			if i <= j then
				v[i], v[j] = v[j], v[i]
				i += 1
				j -= 1
			end
		end
		if k <= j then
			hi = j
		elseif k >= i then
			lo = i
		else
			break
		end
	end
	return v[k]
end

local function first_from(v: { number }, from: number): number
	local m = v[from]
	for i = from + 1, #v do
		if negative_zero_first(v[i], m) then
			m = v[i]
		end
	end
	return m
end

local function median_reordering_in_place(v: { number }): number
	local n = #v
	if n % 2 == 1 then
		return kth_in_place(v, n // 2 + 1)
	end
	local lower = kth_in_place(v, n // 2)
	return r32(0.5 * r32(lower + first_from(v, n // 2 + 1)))
end

local function last_largest_pivot_row(a: { { number } }, col: number, terms: number): number
	local piv = col
	for i = col + 1, terms do
		if math.abs(a[i][col]) >= math.abs(a[piv][col]) then
			piv = i
		end
	end
	return piv
end

local function least_squares_falloff_in_doubles(samples: { { number } }, terms: number): { number }?
	local a = { { 0, 0, 0 }, { 0, 0, 0 }, { 0, 0, 0 } }
	local b = { 0, 0, 0 }
	for _, s in samples do
		local r, c, weight = s[1], s[2], s[3]
		local r2 = r32(r * r)
		local basis = { r2, r2 * r2, r2 * r2 * r2 }
		for i = 1, terms do
			b[i] += weight * basis[i] * (c - 1)
			for j = 1, terms do
				a[i][j] += weight * basis[i] * basis[j]
			end
		end
	end
	for col = 1, terms do
		local piv = last_largest_pivot_row(a, col, terms)
		if math.abs(a[piv][col]) < SINGULAR_PIVOT_BELOW then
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

local MONOTONIC_SLACK = r32(1e-3)
local MONOTONIC_CHECKS = 20

local function only_brightens_outward_staying_above(k: { number }, floor: number): boolean
	local prev = r32(1 + MONOTONIC_SLACK)
	for i = 0, MONOTONIC_CHECKS do
		local c = radial_falloff_at(k, r32(i / MONOTONIC_CHECKS))
		if not (c <= r32(prev + MONOTONIC_SLACK) and c >= floor) then
			return false
		end
		prev = c
	end
	return true
end

local REC709_LUMA_R, REC709_LUMA_G, REC709_LUMA_B = r32(0.2126), r32(0.7152), r32(0.0722)
local TOO_DARK_TO_READ, CLIPPED = r32(1e-3), r32(0.98)
local PI, TAU = r32(math.pi), r32(2 * math.pi)
local RINGS, SECTORS = 8, 16
local ESTIMATE_NEEDS_PX = 16
local RGBA_F32_BYTES = 16
local F32_BYTES = 4
local CENTRE_HAS_NO_DIRECTION_WITHIN_R = r32(0.08)
local EVERY_DIRECTION_REACHES_FROM_R = r32(0.2)
local TAN_22_5_DEGREES = r32(0.414)
local SLOPES_PER_CELL_MIN = 6
local SECTORS_PER_RING_MIN = SECTORS // 2
local RINGS_KNOWN_MIN = 4
local SLOPES_PER_DIRECTION_MIN = 30
local SECTOR_SPREAD_DISCOUNT = r32(0.25)
local CONFIDENCE_ZERO_AT_WEAKEST_OVER_STRONGEST = r32(0.4)
local CONFIDENCE_RAMP_WIDTH = r32(0.3)
local NO_FALLOFF_WHEN_THE_EDGE_KEEPS_MORE_THAN = r32(0.97)
local F32_MAX = 3.4028234663852886e38
local DIRECTION = table.freeze({ horizontal = 1, vertical = 2, diagonal = 3 })

local function brightest_channel_ignoring_nan(r: number, g: number, b: number): number
	local m = r
	if m ~= m or g > m then
		m = g
	end
	if m ~= m or b > m then
		m = b
	end
	return m
end

local function log_luminance_nan_where_unusable(img: Image, w: number, h: number): { number }
	local lum = table.create(w * h, 0 / 0)
	for y, row in img:rows() do
		for x = 0, w - 1 do
			local o = x * RGBA_F32_BYTES
			local r, g, b = buffer.readf32(row, o), buffer.readf32(row, o + F32_BYTES), buffer.readf32(row, o + 2 * F32_BYTES)
			local luma = r32(r32(r32(REC709_LUMA_R * r) + r32(REC709_LUMA_G * g)) + r32(REC709_LUMA_B * b))
			if luma > TOO_DARK_TO_READ and brightest_channel_ignoring_nan(r, g, b) < CLIPPED then
				lum[y * w + x + 1] = r32(math.log(luma))
			end
		end
	end
	return lum
end

local function box_blurred_3x3(lum: { number }, w: number, h: number): { number }
	local across = table.create(w * h, 0 / 0)
	for y = 0, h - 1 do
		local row = y * w + 1
		for x = 1, w - 2 do
			local i = row + x
			across[i] = r32(r32(lum[i - 1] + lum[i]) + lum[i + 1])
		end
	end
	local smooth = table.create(w * h, 0 / 0)
	for y = 1, h - 2 do
		local row = y * w + 1
		for x = 1, w - 2 do
			local i = row + x
			smooth[i] = r32(r32(r32(across[i - w] + across[i]) + across[i + w]) / 9)
		end
	end
	return smooth
end

type RadialSlopes = { cells: { { number } }, by_direction: { { number } } }

local function log_brightness_slopes_per_unit_r(smooth: { number }, w: number, h: number): RadialSlopes
	local half_diag = r32(0.5 * r32(math.sqrt(r32(w * w + h * h))))
	local cells: { { number } } = table.create(RINGS * SECTORS)
	for i = 1, RINGS * SECTORS do
		cells[i] = {}
	end
	local band_hi = r32(r32(math.min(w, h) * 0.5) / half_diag)
	local by_direction: { { number } } = { {}, {}, {} }
	local half_w, half_h = r32(w * 0.5), r32(h * 0.5)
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
			if r < CENTRE_HAS_NO_DIRECTION_WITHIN_R then
				continue
			end
			local radial = r32(r32(r32(r32(gx * dx) + r32(gy * dy)) / d) * half_diag)
			local ring = math.min(math.floor(r32(r * RINGS)), RINGS - 1)
			local angle = r32(r32(math.atan2(dy, dx)) + PI)
			local sector = math.min(math.floor(r32(r32(angle / TAU) * SECTORS)), SECTORS - 1)
			table.insert(cells[ring * SECTORS + sector + 1], radial)
			if r >= EVERY_DIRECTION_REACHES_FROM_R and r <= band_hi then
				local ax, ay = math.abs(dx), math.abs(dy)
				local direction = if ay < r32(ax * TAN_22_5_DEGREES)
					then DIRECTION.horizontal
					elseif ax < r32(ay * TAN_22_5_DEGREES) then DIRECTION.vertical
					else DIRECTION.diagonal
				table.insert(by_direction[direction], radial)
			end
		end
	end
	return { cells = cells, by_direction = by_direction }
end

local function sign_with_negative_zero(m: number): number
	return if m > 0 or (m == 0 and 1 / m > 0) then 1 else -1
end

local function ring_slopes_beyond_the_sectors_disagreement(cells: { { number } }): ({ number | false }, number)
	local slopes: { number | false } = table.create(RINGS, false)
	local innermost_ring_counts_as_flat = 0
	slopes[1] = innermost_ring_counts_as_flat
	local known = 1
	for ring = 1, RINGS - 1 do
		local sector_medians = {}
		for sector = 1, SECTORS do
			local c = cells[ring * SECTORS + sector]
			if #c >= SLOPES_PER_CELL_MIN then
				table.insert(sector_medians, median_reordering_in_place(c))
			end
		end
		if #sector_medians >= SECTORS_PER_RING_MIN then
			local m = median_reordering_in_place(sector_medians)
			local deviations = table.create(#sector_medians)
			for i, x in sector_medians do
				deviations[i] = math.abs(r32(x - m))
			end
			local spread = median_reordering_in_place(deviations)
			slopes[ring + 1] = sign_with_negative_zero(m) * math.max(r32(math.abs(m) - r32(SECTOR_SPREAD_DISCOUNT * spread)), 0)
			known += 1
		end
	end
	return slopes, known
end

local function confidence_every_direction_darkens_alike(by_direction: { { number } }): number?
	local strongest, weakest = 0, F32_MAX
	for _, slopes in by_direction do
		local fall = math.max(-median_reordering_in_place(slopes), 0)
		strongest = math.max(strongest, fall)
		weakest = math.min(weakest, fall)
	end
	if strongest <= 0 then
		return nil
	end
	local ratio = r32(weakest / strongest)
	return math.clamp(r32(r32(ratio - CONFIDENCE_ZERO_AT_WEAKEST_OVER_STRONGEST) / CONFIDENCE_RAMP_WIDTH), 0, 1)
end

local function falloff_at_each_ring_edge_integrated_from_the_centre(slopes: { number | false }, confidence: number): { { number } }
	local samples: { { number } } = {}
	local log_c, last_known = 0, 0
	for ring = 1, RINGS do
		local slope = slopes[ring]
		if slope then
			last_known = slope
		end
		local lens_falloff_never_brightens_outward = math.min(last_known, 0)
		log_c = r32(log_c + r32(r32(confidence * lens_falloff_never_brightens_outward) / RINGS))
		table.insert(samples, { ring / RINGS, r32(math.exp(log_c)), 1 })
	end
	table.insert(samples, { 0, 1, 1 })
	return samples
end

local function fitted_falloff_or_r2_alone(samples: { { number } }): { number }?
	local floor = 1 / ESTIMATE_GAIN_AT_THE_CORNERS_MAX
	local k = least_squares_falloff_in_doubles(samples, 2)
	if not k then
		return nil
	end
	if only_brightens_outward_staying_above(k, floor) then
		return k
	end
	local k1 = least_squares_falloff_in_doubles(samples, 1)
	if not k1 then
		return nil
	end
	local r2_alone = { math.max(k1[1], floor - 1), 0, 0 }
	return if only_brightens_outward_staying_above(r2_alone, r32(floor - MONOTONIC_SLACK)) then r2_alone else nil
end

local function estimated_falloff_from_radial_symmetry(img: Image): { number }?
	local w, h = img:size()
	if w < ESTIMATE_NEEDS_PX or h < ESTIMATE_NEEDS_PX then
		return nil
	end
	local smooth = box_blurred_3x3(log_luminance_nan_where_unusable(img, w, h), w, h)
	local radial = log_brightness_slopes_per_unit_r(smooth, w, h)
	local slopes, known = ring_slopes_beyond_the_sectors_disagreement(radial.cells)
	if known < RINGS_KNOWN_MIN then
		return nil
	end
	for _, slopes_in_direction in radial.by_direction do
		if #slopes_in_direction < SLOPES_PER_DIRECTION_MIN then
			return nil
		end
	end
	local confidence = confidence_every_direction_darkens_alike(radial.by_direction)
	if not confidence then
		return nil
	end
	local samples = falloff_at_each_ring_edge_integrated_from_the_centre(slopes, confidence)
	if samples[RINGS][2] > NO_FALLOFF_WHEN_THE_EDGE_KEEPS_MORE_THAN then
		return nil
	end
	return fitted_falloff_or_r2_alone(samples)
end

local function file_gain_grids(ctx: Ctx): { number }?
	return if ctx.shading then gain_grids_as_probe_data_unless_unusable(ctx.shading) else nil
end

local function only_the_estimate_needs_a_frame(p: Params, ctx: Ctx): boolean
	return switched_on(p.vignetting) and not file_gain_grids(ctx) and not usable_lens_profile_falloff(ctx)
end

hooks.probe_needed = only_the_estimate_needs_a_frame

function hooks.probe(p: Params, ctx: Ctx, img: Image?): ({ number }, { number }?)
	if not switched_on(p.vignetting) then
		return NO_CORRECTION
	end
	local data = file_gain_grids(ctx)
	if data then
		return { 0, 0, 0, PROBE_MODE.gain_grids }, data
	end
	local k = usable_lens_profile_falloff(ctx) or (img and estimated_falloff_from_radial_symmetry(img))
	if not k then
		return NO_CORRECTION
	end
	return { k[1], k[2], k[3], PROBE_MODE.radial }
end

local KEEP_THE_LAST_LINE = nil

function hooks.status(p: Params, ctx: Ctx, probe: { number }?): string?
	if file_gain_grids(ctx) then
		return "Camera data"
	end
	local profile = ctx.lens_profile
	if profile and usable_lens_profile_falloff(ctx) then
		return "Lens profile: " .. profile.lens .. (if profile.imported then " (imported)" else "")
	end
	if not switched_on(p.vignetting) then
		return "Estimated"
	end
	if not probe then
		return KEEP_THE_LAST_LINE
	end
	return if probe[4] == PROBE_MODE.none then "Unavailable" else "Estimated"
end

function hooks.lens_warp(p: Params): LensWarpParts
	return { distortion = switched_on(p.distortion), chromatic_aberration = switched_on(p.chromatic_aberration) }
end

local function vignetting_off_leaves_only_the_lens_warp(p: Params): boolean
	return not switched_on(p.vignetting)
end

hooks.identity = vignetting_off_leaves_only_the_lens_warp

local function v1_keeps_correcting_vignetting_only_so_old_edits_do_not_move(p: any): Writes
	return { vignetting = true, distortion = false, chromatic_aberration = false }
end

hooks.migrate = { [1] = v1_keeps_correcting_vignetting_only_so_old_edits_do_not_move }

return hooks
