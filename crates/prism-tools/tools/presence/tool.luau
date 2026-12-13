--!strict
type Params = {
	presence: { texture: number, clarity: number, dehaze: number, vibrance: number, saturation: number },
}

local f32 = prism.f32
local hooks: Hooks<Params> = {}

local RENDER_PX_PER_QUARTER_SIZE_TEXEL = 4
local AIRLIGHT_WHEN_THERE_IS_NO_FRAME = table.freeze({ 1, 1, 1, 1 })
local DARK_CHANNEL_PATCH_RADIUS_PER_LONG_EDGE = f32(0.015)
local DARK_CHANNEL_PATCH_RADIUS_PX = table.freeze({ min = 1, max = 3 })
local BRIGHTEST_SHARE_OF_DARK_CHANNEL = f32(0.001)
local AIRLIGHT_CHANNEL_FLOOR = 0.02
local RGBA_F32_BYTES = 16
local F32_BYTES = 4

local function quarter_size_reach(texels: number): Length
	return { render_px = RENDER_PX_PER_QUARTER_SIZE_TEXEL * texels }
end

function hooks.reach(p: Params, ctx: Ctx, pass: string): Length
	local scale = f32(ctx.render_px_per_source_px)
	if pass == "dehaze_min_h" or pass == "dehaze_min_v" then
		return quarter_size_reach(math.clamp(math.round(f32(f32(8 * scale) * 0.25)), 1, 12))
	elseif string.find(pass, "^dehaze_gf") then
		return quarter_size_reach(math.clamp(math.round(f32(f32(20 * scale) * 0.25)), 2, 20))
	elseif pass == "texture_h" or pass == "texture_v" then
		local sigma_hi = math.max(f32(6 * scale), f32(0.4))
		return { render_px = math.min(math.ceil(f32(sigma_hi * 3)), 32) + 4 }
	end
	error(`no reach for pass {pass}`)
end

local function only_dehaze_reads_the_airlight(p: Params, ctx: Ctx): boolean
	return p.presence.dehaze ~= 0
end

hooks.probe_needed = only_dehaze_reads_the_airlight

local function at_least_positive_zero(x: number): number
	return if x > 0 then x else 0
end

local function smallest_channel_ignoring_nan(row: buffer, at: number): number
	local m = buffer.readf32(row, at)
	for channel = 1, 2 do
		local c = buffer.readf32(row, at + channel * F32_BYTES)
		if m ~= m or c < m then
			m = c
		end
	end
	return m
end

local function dark_channel(img: Image, w: number, h: number): Image
	local dark = prism.blob(w, h, 1, "f32")
	local line = buffer.create(w * F32_BYTES)
	for y, row in img:rows() do
		for x = 0, w - 1 do
			buffer.writef32(line, x * F32_BYTES, at_least_positive_zero(smallest_channel_ignoring_nan(row, x * RGBA_F32_BYTES)))
		end
		dark:set_row(y, line)
	end
	local radius = math.clamp(
		math.round(f32(math.max(w, h) * DARK_CHANNEL_PATCH_RADIUS_PER_LONG_EDGE)),
		DARK_CHANNEL_PATCH_RADIUS_PX.min,
		DARK_CHANNEL_PATCH_RADIUS_PX.max
	)
	return prism.min_filter(dark, radius)
end

local function kept_before(m_a: number, at_a: number, m_b: number, at_b: number): boolean
	return m_a > m_b or (m_a == m_b and at_a < at_b)
end

local function sift_down_weakest_first(heap_m: { number }, heap_at: { number }, size: number, from: number)
	local i = from
	local m, at = heap_m[i], heap_at[i]
	while true do
		local child = 2 * i
		if child > size then
			break
		end
		if child < size and kept_before(heap_m[child], heap_at[child], heap_m[child + 1], heap_at[child + 1]) then
			child += 1
		end
		if not kept_before(m, at, heap_m[child], heap_at[child]) then
			break
		end
		heap_m[i], heap_at[i] = heap_m[child], heap_at[child]
		i = child
	end
	heap_m[i], heap_at[i] = m, at
end

local function sift_up_weakest_first(heap_m: { number }, heap_at: { number }, from: number)
	local i = from
	local m, at = heap_m[i], heap_at[i]
	while i > 1 do
		local parent = i // 2
		if not kept_before(heap_m[parent], heap_at[parent], m, at) then
			break
		end
		heap_m[i], heap_at[i] = heap_m[parent], heap_at[parent]
		i = parent
	end
	heap_m[i], heap_at[i] = m, at
end

local function brightest_in_order_ties_by_position(dark: Image, w: number, k: number): { number }
	local heap_m: { number }, heap_at: { number } = table.create(k), table.create(k)
	local count = 0
	for y, row in dark:rows() do
		for x = 0, w - 1 do
			local m = buffer.readf32(row, x * F32_BYTES)
			if count < k then
				count += 1
				heap_m[count], heap_at[count] = m, y * w + x
				sift_up_weakest_first(heap_m, heap_at, count)
			elseif m > heap_m[1] then
				heap_m[1], heap_at[1] = m, y * w + x
				sift_down_weakest_first(heap_m, heap_at, count, 1)
			end
		end
	end
	local order = table.create(count)
	for i = 1, count do
		order[i] = i
	end
	table.sort(order, function(a: number, b: number): boolean
		return kept_before(heap_m[a], heap_at[a], heap_m[b], heap_at[b])
	end)
	local top_at = table.create(count)
	for i, slot in order do
		top_at[i] = heap_at[slot]
	end
	return top_at
end

function hooks.probe(p: Params, ctx: Ctx, img: Image?): { number }
	if not img then
		return AIRLIGHT_WHEN_THERE_IS_NO_FRAME
	end
	local w, h = img:size()
	local n = w * h
	if n == 0 then
		return AIRLIGHT_WHEN_THERE_IS_NO_FRAME
	end
	local k = math.clamp(math.ceil(f32(n * BRIGHTEST_SHARE_OF_DARK_CHANNEL)), 1, n)
	local brightest = brightest_in_order_ties_by_position(dark_channel(img, w, h), w, k)
	local sr, sg, sb = 0, 0, 0
	for _, at in brightest do
		local cr, cg, cb = img:get(at % w, at // w)
		sr += at_least_positive_zero(cr)
		sg += at_least_positive_zero(cg)
		sb += at_least_positive_zero(cb)
	end
	local inv = 1 / k
	local function floored(sum: number): number
		return f32(math.max(sum * inv, AIRLIGHT_CHANNEL_FLOOR))
	end
	return { floored(sr), floored(sg), floored(sb), 1 }
end

return hooks
