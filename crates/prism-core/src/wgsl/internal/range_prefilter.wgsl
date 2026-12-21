#include "core/oklab.wgsl"

const BRIGHTER_THAN_ANY_SCENE = 1e30;

fn prefilter_guide(rgb: vec3f) -> vec3f {
    let finite = all(rgb == rgb) && all(abs(rgb) < vec3f(BRIGHTER_THAN_ANY_SCENE));
    return select(vec3f(0.0), core_to_oklab(rgb), finite);
}
