#include "value_of_each_code.wgsl"

fn source_texel(at: vec2i) -> vec4f {
    return linear_texel_of_codes(core_load(core_input, at));
}

#include "resample_in_chunks_main.wgsl"
