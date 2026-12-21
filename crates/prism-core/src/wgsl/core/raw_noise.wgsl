struct CoreRawNoise {
    shot_gain: f32,
    read_variance: f32,
}

fn core_raw_noise(color: u32) -> CoreRawNoise {
    return CoreRawNoise(core_globals.raw_noise_shot_gain[color], core_globals.raw_noise_read_variance[color]);
}
