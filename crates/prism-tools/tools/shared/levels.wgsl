fn apply_levels(px: vec4f, black_point: f32, white_point: f32) -> vec4f {
    if (black_point == 0.0 && white_point == 100.0) { return px; }
    let lo = black_point / 100.0;
    let hi_percent_of_linear_0_1 = white_point / 100.0;
    let hi = hi_percent_of_linear_0_1;
    let widened_so_a_closed_or_inverted_gap_stays_finite = max(hi - lo, 1e-3);
    let gap = widened_so_a_closed_or_inverted_gap_stays_finite;
    let clipped_below_black_with_headroom_kept_above_white =
        max((px.rgb - vec3f(lo)) / gap, vec3f(0.0));
    return vec4f(clipped_below_black_with_headroom_kept_above_white, px.a);
}
