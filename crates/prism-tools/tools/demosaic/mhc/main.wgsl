var<private> center: vec2i;
var<private> dims_i: vec2i;

fn l(dx: i32, dy: i32) -> f32 {
    return textureLoad(core_input, clamp(center + vec2i(dx, dy), vec2i(0), dims_i - 1), 0).r;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    center = vec2i(id.xy);
    dims_i = vec2i(dims);
    let c = core_cfa(center);
    let v = l(0, 0);
    let cross = l(0, -1) + l(0, 1) + l(-1, 0) + l(1, 0);
    let far = l(0, -2) + l(0, 2) + l(-2, 0) + l(2, 0);
    let diag = l(-1, -1) + l(1, -1) + l(-1, 1) + l(1, 1);
    var rgb = vec3f(0.0);
    if (c == 1u) {
        // Green site: which color sits left/right decides the horizontal vs vertical kernel.
        let h = l(-1, 0) + l(1, 0);
        let vv = l(0, -1) + l(0, 1);
        let hfar = l(-2, 0) + l(2, 0);
        let vfar = l(0, -2) + l(0, 2);
        let along_h = (5.0 * v + 4.0 * h - hfar - diag + 0.5 * vfar) / 8.0;
        let along_v = (5.0 * v + 4.0 * vv - vfar - diag + 0.5 * hfar) / 8.0;
        let hc = core_cfa(center + vec2i(1, 0));
        rgb.g = v;
        if (hc == 0u) { rgb.r = along_h; rgb.b = along_v; } else { rgb.b = along_h; rgb.r = along_v; }
    } else {
        // Red or blue site.
        let g = (4.0 * v + 2.0 * cross - far) / 8.0;
        let other = (6.0 * v + 2.0 * diag - 1.5 * far) / 8.0;
        rgb.g = g;
        if (c == 0u) { rgb.r = v; rgb.b = other; } else { rgb.b = v; rgb.r = other; }
    }
    textureStore(core_out, center, vec4f(max(rgb, vec3f(0.0)), 1.0));
}
