#include "output_sharpen_kernel.wgsl"

const noise_stops_at_middle_grey: f32 = 0.05;
const light_of_middle_grey: f32 = 0.18;
const halo_stops_at_most: f32 = 0.25;

struct Surroundings {
    lowest: f32,
    highest: f32,
    detail_energy: f32,
}

fn surroundings_without(here: f32, px: vec2i) -> Surroundings {
    let total = blur_weights_total();
    let beside = blur_falloff(1) / (total * total);
    let diagonal = beside * blur_falloff(1);
    var around = Surroundings(1e9, -1e9, 0.0);
    var peak_energy = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            if (x == 0 && y == 0) { continue; }
            let neighbour = core_load(tex_levels, px + vec2i(x, y)).xy;
            let share_of_here = select(beside, diagonal, x != 0 && y != 0);
            let base_without_here = (neighbour.y - share_of_here * here) / (1.0 - share_of_here);
            let detail = neighbour.x - base_without_here;
            let energy = detail * detail;
            around.lowest = min(around.lowest, neighbour.x);
            around.highest = max(around.highest, neighbour.x);
            around.detail_energy += energy;
            peak_energy = max(peak_energy, energy);
        }
    }
    around.detail_energy = (around.detail_energy - peak_energy) / 7.0;
    return around;
}

fn share_above_noise(detail_energy: f32, base: f32) -> f32 {
    let shot_noise_energy = noise_stops_at_middle_grey * noise_stops_at_middle_grey * light_of_middle_grey / exp2(base);
    return max(0.0, 1.0 - 2.0 * shot_noise_energy / max(detail_energy, 1e-12));
}

fn limited_to_surroundings(boost: f32, here: f32, around: Surroundings) -> f32 {
    let room = max(0.0, select(here - around.lowest, around.highest - here, boost > 0.0));
    let beyond = abs(boost) - room;
    if (beyond <= 0.0) { return boost; }
    return sign(boost) * (room + halo_stops_at_most * beyond / (halo_stops_at_most + beyond));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(core_out);
    if (id.x >= dims.x || id.y >= dims.y) { return; }
    let px = vec2i(id.xy);
    let rendered = textureLoad(core_input, px, 0);
    let level = textureLoad(tex_levels, px, 0).xy;
    let around = surroundings_without(level.x, px);
    let boost = p.strength * share_above_noise(around.detail_energy, level.y) * (level.x - level.y);
    textureStore(core_out, px, vec4f(rendered.rgb * exp2(limited_to_surroundings(boost, level.x, around)), rendered.a));
}
