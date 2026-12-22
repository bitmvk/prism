const GROUP = 8;
const CHUNK_TEXELS = 256;
const WIDEST_CHUNK = 128;
var<workgroup> chunk: array<vec4f, CHUNK_TEXELS>;

@compute @workgroup_size(8, 8)
fn main(
    @builtin(global_invocation_id) id: vec3u,
    @builtin(local_invocation_index) li: u32,
    @builtin(workgroup_id) group: vec3u,
) {
    let dims = textureDimensions(core_out);
    let ratio = p.src_px_per_render_px;
    let last_source_px = vec2i(p.src_size_full_res_px) - 1;
    let o = vec2f(id.xy) + vec2f(p.render_origin_px);
    let x0 = o * ratio;
    let x1 = (o + 1.0) * ratio;
    let first = vec2i(floor(x0));
    let last = vec2i(ceil(x1));
    let group_o = vec2f(vec2i(group.xy) * GROUP + p.render_origin_px);
    let group_first = vec2i(floor(group_o * ratio));
    let group_last = vec2i(ceil((group_o + f32(GROUP)) * ratio));
    let chunk_w = min(group_last.x - group_first.x, WIDEST_CHUNK);
    let chunk_h = CHUNK_TEXELS / chunk_w;
    var acc = vec4f(0.0);
    var wsum = 0.0;
    for (var cy = group_first.y; cy < group_last.y; cy += chunk_h) {
        for (var cx = group_first.x; cx < group_last.x; cx += chunk_w) {
            for (var t = i32(li); t < chunk_w * chunk_h; t += GROUP * GROUP) {
                let q = vec2i(cx + t % chunk_w, cy + t / chunk_w);
                if (all(q < group_last)) {
                    let clamped = clamp(q, vec2i(0), last_source_px);
                    chunk[t] = source_texel(clamped - core_globals.input_origin);
                }
            }
            workgroupBarrier();
            for (var y = max(first.y, cy); y < min(last.y, cy + chunk_h); y++) {
                let wy = min(f32(y + 1), x1.y) - max(f32(y), x0.y);
                for (var x = max(first.x, cx); x < min(last.x, cx + chunk_w); x++) {
                    let wx = min(f32(x + 1), x1.x) - max(f32(x), x0.x);
                    acc += chunk[(y - cy) * chunk_w + (x - cx)] * (wx * wy);
                    wsum += wx * wy;
                }
            }
            workgroupBarrier();
        }
    }
    if (id.x < dims.x && id.y < dims.y) {
        let c = acc / max(wsum, 1e-8);
        textureStore(core_out, vec2i(id.xy), vec4f(p.source_to_working * c.rgb, c.a));
    }
}
