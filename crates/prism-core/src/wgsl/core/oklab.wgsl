fn core_internal_lms_to_oklab(lms: vec3f) -> vec3f {
    let l = sign(lms) * pow(abs(lms), vec3f(1.0 / 3.0));
    return l * mat3x3f(
        vec3f(0.2104542553, 0.7936177850, -0.0040720468),
        vec3f(1.9779984951, -2.4285922050, 0.4505937099),
        vec3f(0.0259040371, 0.7827717662, -0.8086757660));
}

fn core_internal_oklab_to_lms(lab: vec3f) -> vec3f {
    let l = lab * mat3x3f(
        vec3f(1.0, 0.3963377774, 0.2158037573),
        vec3f(1.0, -0.1055613458, -0.0638541728),
        vec3f(1.0, -0.0894841775, -1.2914855480));
    return l * l * l;
}

fn core_to_oklab(rgb: vec3f) -> vec3f {
    return core_internal_lms_to_oklab(core_globals.to_oklab_lms * rgb);
}

fn core_from_oklab(lab: vec3f) -> vec3f {
    return core_globals.from_oklab_lms * core_internal_oklab_to_lms(lab);
}

fn core_to_oklch(rgb: vec3f) -> vec3f {
    let lab = core_to_oklab(rgb);
    let c = length(lab.yz);
    var h = 0.0;
    let is_neutral = c <= 1e-8;
    if (!is_neutral) {
        h = degrees(atan2(lab.z, lab.y));
        if (h < 0.0) { h += 360.0; }
    }
    return vec3f(lab.x, c, h);
}

fn core_from_oklch(lch: vec3f) -> vec3f {
    let h = radians(lch.z);
    return core_from_oklab(vec3f(lch.x, lch.y * cos(h), lch.y * sin(h)));
}
