local create, readf32, writef32, len = buffer.create, buffer.readf32, buffer.writef32, buffer.len
local new, typeof, next, rawget, rawlen = table.create, typeof, next, rawget, rawlen

local BYTES_PER_F32 = 4
local PRESSURE_OFFSET = 2 * BYTES_PER_F32
local BYTES_PER_POINT = PRESSURE_OFFSET + BYTES_PER_F32

local function points_from_buffer(b: buffer): { any }
	local n = len(b) // BYTES_PER_POINT
	local points = new(n)
	for i = 0, n - 1 do
		local o = i * BYTES_PER_POINT
		points[i + 1] = {
			at = vector.create(readf32(b, o), readf32(b, o + BYTES_PER_F32), 0),
			pressure = readf32(b, o + PRESSURE_OFFSET),
		}
	end
	return points
end

local function buffer_from_plain_points(points: any): buffer?
	if typeof(points) ~= "table" then
		return nil
	end
	local n = rawlen(points)
	local b = create(n * BYTES_PER_POINT)
	local count = 0
	for k, p in next, points do
		count += 1
		if typeof(k) ~= "number" or k < 1 or k > n or k % 1 ~= 0 or typeof(p) ~= "table" then
			return nil
		end
		local at, pressure = rawget(p, "at"), rawget(p, "pressure")
		if typeof(at) ~= "vector" or typeof(pressure) ~= "number" then
			return nil
		end
		local keys = 0
		for _ in next, p do
			keys += 1
		end
		if keys ~= 2 then
			return nil
		end
		local o = (k - 1) * BYTES_PER_POINT
		writef32(b, o, at.x)
		writef32(b, o + BYTES_PER_F32, at.y)
		writef32(b, o + PRESSURE_OFFSET, pressure)
	end
	return if count == n then b else nil
end

return points_from_buffer, buffer_from_plain_points
