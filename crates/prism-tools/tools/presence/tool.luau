--!strict
-- builtin.presence's hooks: the reach of its spatial passes, and Dehaze's airlight, a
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

-- Pixels of context a pass reads around a tile, for the passes whose radius is clamped in
-- render px. The dehaze passes run at quarter size, so each of their texels is 4 render px.
function hooks.reach(p: Params, ctx: Ctx, pass: string): Length
	local scale = f32(ctx.render_px_per_source_px)
	if pass == "dehaze_min_h" or pass == "dehaze_min_v" then
		return { render_px = 4 * math.clamp(math.round(f32(f32(8 * scale) * 0.25)), 1, 12) }
	elseif string.find(pass, "^dehaze_gf") then
		return { render_px = 4 * math.clamp(math.round(f32(f32(20 * scale) * 0.25)), 2, 20) }
	elseif pass == "texture_h" or pass == "texture_v" then
		local sigma_hi = math.max(f32(6 * scale), f32(0.4))
		return { render_px = math.min(math.ceil(f32(sigma_hi * 3)), 32) + 4 }
	end
	error(`no reach for pass {pass}`)
end

-- Only Dehaze reads the airlight.
function hooks.probe_needed(p: Params, ctx: Ctx): boolean
	return p.presence.dehaze ~= 0
end

-- The atmospheric light for Dehaze (He et al.'s dark-channel prior, as darktable has it),
-- from the frame before Presence at probe size (Tone and White Balance already applied):
-- 1. the dark channel, min(r, g, b) over a square patch (`prism.min_filter`);
-- 2. the mean colour of the brightest 0.1 % of dark-channel pixels, each channel at least
--    0.02 so near-black frames don't divide by zero.
--
-- It matches the Rust hook it replaced on every input: min(r, g, b) ignores NaN channels
-- (Rust's `f32::min`), and negative, -0 and NaN minimums count as +0, so the patch minimums
-- are exact in any order and ties rank by position alone. It reads no params (tool.toml's
-- `probe_params = []`): only `probe_needed` reads Dehaze.
function hooks.probe(p: Params, ctx: Ctx, img: Image?): { number }
	if not img then
		return { 1, 1, 1, 1 }
	end
	local w, h = img:size()
	local n = w * h
	if n == 0 then
		return { 1, 1, 1, 1 }
	end
	-- min(r, g, b) per pixel, at least +0.
	local dark = prism.blob(w, h, 1, "f32")
	local line = buffer.create(w * 4)
	for y, row in img:rows() do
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
			buffer.writef32(line, x * 4, if m > 0 then m else 0)
		end
		dark:set_row(y, line)
	end
	local r = math.clamp(math.round(f32(math.max(w, h) * f32(0.015))), 1, 3)
	dark = prism.min_filter(dark, r)

	-- The `k` brightest pixels, best first (ties by position: the pixels come in order), by
	-- insertion.
	local k = math.clamp(math.ceil(f32(n * f32(0.001))), 1, n)
	local top_dark: { number }, top_at: { number } = table.create(k), table.create(k)
	local count = 0
	for y, row in dark:rows() do
		for x = 0, w - 1 do
			local m = buffer.readf32(row, x * 4)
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
