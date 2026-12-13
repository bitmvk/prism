const ELEMENTS_WORTH_A_THREAD: usize = 1 << 16;

pub(crate) fn for_each_row_band<T: Send>(
    out: &mut [T],
    row_len: usize,
    fill: impl Fn(usize, &mut [T]) + Sync,
) {
    let rows = out.len().checked_div(row_len).unwrap_or(0);
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(out.len() / ELEMENTS_WORTH_A_THREAD)
        .clamp(1, rows.max(1));
    if workers == 1 {
        fill(0, out);
        return;
    }
    let band_rows = rows.div_ceil(workers);
    let fill = &fill;
    std::thread::scope(|scope| {
        for (band, out) in out.chunks_mut(band_rows * row_len).enumerate() {
            scope.spawn(move || fill(band * band_rows, out));
        }
    });
}

pub(crate) fn for_each_row_band_of_planes<T: Send, const P: usize>(
    planes: [&mut [T]; P],
    row_len: usize,
    fill: impl Fn(usize, [&mut [T]; P]) + Sync,
) {
    let len = planes.first().map_or(0, |p| p.len());
    assert!(
        planes.iter().all(|p| p.len() == len),
        "every plane holds the same rows"
    );
    let rows = len.checked_div(row_len).unwrap_or(0);
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(P * len / ELEMENTS_WORTH_A_THREAD)
        .clamp(1, rows.max(1));
    if workers == 1 {
        fill(0, planes);
        return;
    }
    let band_len = rows.div_ceil(workers) * row_len;
    let mut bands = planes.map(|p| p.chunks_mut(band_len));
    let fill = &fill;
    std::thread::scope(|scope| {
        for band in 0.. {
            let mut next = bands.each_mut().map(Iterator::next);
            if next.iter().any(Option::is_none) {
                break;
            }
            let slices =
                std::array::from_fn(|i| next[i].take().expect("every plane has this band"));
            scope.spawn(move || fill(band * (band_len / row_len), slices));
        }
    });
}
