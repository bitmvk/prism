fn source_texel(at: vec2i) -> vec4f {
    return core_load(core_input, at);
}

#include "resample_in_chunks_main.wgsl"
