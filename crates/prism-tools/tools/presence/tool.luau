--!strict
-- builtin.presence's hooks: the halo of its spatial stages, and Dehaze's airlight, a
-- whole-frame statistic its shaders read as `core_probe().rgb`.
--
-- The app computed these in Rust (f32) before; the conformance tests
-- (crates/prism-tools/src/conformance.rs) hold this file to the same answers bit for bit,
-- so each f32 step is rounded with `prism.f32`.

type Params = {
	presence: { texture: number, clarity: number, dehaze: number, vibrance: number, saturation: number },
}

local f32 = prism.f32
local hooks: Hooks<Params> = {}

-- Pixels of context each active stage reads around a tile, in render px. The stages run
-- one after another, so their halos add up.
function hooks.halo(p: Params, ctx: Ctx): number
	local s = p.presence
	local scale = f32(ctx.scale)
	local halo = 0
	if s.dehaze ~= 0 then
		local r_min = math.clamp(math.round(f32(f32(8 * scale) * 0.25)), 1, 12)
		local r_g = math.clamp(math.round(f32(f32(20 * scale) * 0.25)), 2, 20)
		halo += math.ceil(4 * (r_min + 2 * r_g) + 16)
	end
	if s.texture ~= 0 then
		local sigma_hi = math.max(f32(6 * scale), f32(0.4))
		local r_hi = math.min(math.ceil(f32(sigma_hi * 3)), 32)
		halo += math.ceil(r_hi + 4)
	end
	if s.clarity ~= 0 then
		halo += math.ceil(f32(f32(f32(40 * scale) * 1.5) + 16))
	end
	return halo
end

-- Only Dehaze reads the airlight.
function hooks.probe_needed(p: Params, ctx: Ctx): boolean
	return p.presence.dehaze ~= 0
end

-- The atmospheric light for Dehaze (He et al.'s dark-channel prior, as darktable has it),
-- from the frame before Presence at probe size (Tone and White Balance already applied):
-- 1. the dark channel, min(r, g, b) over a square patch (a separable min filter);
-- 2. the mean colour of the brightest 0.1 % of dark-channel pixels, each channel at least
--    0.02 so near-black frames don't divide by zero.
--
-- It matches the Rust hook it replaced on every input: min(r, g, b) ignores NaN channels
-- (Rust's `f32::min`), and negative, -0 and NaN minimums count as +0, so the patch minimums
-- are exact in any order and ties rank by position alone.
function hooks.probe(p: Params, ctx: Ctx, img: Image?): { number }
	if not img then
		return { 1, 1, 1, 1 }
	end
	local w, h = img:size()
	local n = w * h
	if n == 0 then
		return { 1, 1, 1, 1 }
	end
	-- Pixel i's (0-based) values at byte i * 4.
	local dc0 = buffer.create(n * 4)
	for y, row in img:rows() do
		local base = y * w * 4
		for x = 0, w - 1 do
			local o = x * 16
			local m = buffer.readf32(row, o)
			local c = buffer.readf32(row, o + 4)
			if m ~= m or c < m then
				m = c
			end
			c = buffer.readf32(row, o + 8)
			if m ~= m or c < m then
				m = c
			end
			buffer.writef32(dc0, base + x * 4, if m > 0 then m else 0)
		end
	end

	local r = math.clamp(math.round(f32(math.max(w, h) * f32(0.015))), 1, 3)
	local min_h = buffer.create(n * 4)
	for y = 0, h - 1 do
		local row = y * w
		for x = 0, w - 1 do
			local m = math.huge
			for xi = math.max(x - r, 0), math.min(x + r, w - 1) do
				m = math.min(m, buffer.readf32(dc0, (row + xi) * 4))
			end
			buffer.writef32(min_h, (row + x) * 4, m)
		end
	end

	-- The vertical pass, keeping the `k` brightest pixels, best first (ties by position: the
	-- pixels come in order), by insertion.
	local k = math.clamp(math.ceil(f32(n * f32(0.001))), 1, n)
	local top_dark: { number }, top_at: { number } = table.create(k), table.create(k)
	local count = 0
	for y = 0, h - 1 do
		local y0, y1 = math.max(y - r, 0), math.min(y + r, h - 1)
		for x = 0, w - 1 do
			local m = math.huge
			for yi = y0, y1 do
				m = math.min(m, buffer.readf32(min_h, (yi * w + x) * 4))
			end
			if count < k or m > top_dark[k] then
				local at = if count < k then count + 1 else k
				count = at
				while at > 1 and m > top_dark[at - 1] do
					top_dark[at], top_at[at] = top_dark[at - 1], top_at[at - 1]
					at -= 1
				end
				top_dark[at], top_at[at] = m, y * w + x
			end
		end
	end

	-- Their mean colour, summed in rank order, negative and NaN channels as 0.
	local sr, sg, sb = 0, 0, 0
	for i = 1, k do
		local at = top_at[i]
		local cr, cg, cb = img:get(at % w, at // w)
		sr += if cr > 0 then cr else 0
		sg += if cg > 0 then cg else 0
		sb += if cb > 0 then cb else 0
	end
	local inv = 1 / k
	return { f32(math.max(sr * inv, 0.02)), f32(math.max(sg * inv, 0.02)), f32(math.max(sb * inv, 0.02)), 1 }
end

return hooks
