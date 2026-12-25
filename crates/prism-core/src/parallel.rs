const ELEMENTS_WORTH_A_THREAD: usize = 1 << 16;

pub fn rows_per_band(rows: usize, elements: usize) -> usize {
    let threads_worth_running = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(elements / ELEMENTS_WORTH_A_THREAD)
        .clamp(1, rows.max(1));
    rows.div_ceil(threads_worth_running).max(1)
}

pub fn for_each_band<B: Send>(bands: impl IntoIterator<Item = B>, work: impl Fn(B) + Sync) {
    let mut bands = bands.into_iter();
    let Some(first) = bands.next() else {
        return;
    };
    let Some(second) = bands.next() else {
        work(first);
        return;
    };
    let work = &work;
    std::thread::scope(|scope| {
        for band in [first, second].into_iter().chain(bands) {
            scope.spawn(move || work(band));
        }
    });
}

pub fn for_each_row_band<T: Send>(
    out: &mut [T],
    row_len: usize,
    fill_band_from_row: impl Fn(usize, &mut [T]) + Sync,
) {
    if out.is_empty() {
        return;
    }
    assert!(
        row_len > 0 && out.len().is_multiple_of(row_len),
        "rows of {row_len} tile an output of {} elements",
        out.len()
    );
    let rows_per_band = rows_per_band(out.len() / row_len, out.len());
    for_each_band(
        out.chunks_mut(rows_per_band * row_len).enumerate(),
        |(band, rows)| fill_band_from_row(band * rows_per_band, rows),
    );
}

pub fn fill_rows_in_parallel<T: Send>(
    out: &mut [T],
    row_len: usize,
    fill_row: impl Fn(usize, &mut [T]) + Sync,
) {
    for_each_row_band(out, row_len, |first_row, band| {
        for (y, row) in (first_row..).zip(band.chunks_mut(row_len)) {
            fill_row(y, row);
        }
    });
}

pub fn for_each_row_in_parallel<R: Send>(
    rows: Vec<R>,
    elements_per_row: usize,
    visit: impl Fn(usize, R) + Sync,
) {
    let rows_per_band = rows_per_band(rows.len(), rows.len() * elements_per_row);
    let mut rows = rows.into_iter().enumerate();
    let bands = std::iter::from_fn(|| {
        let band: Vec<(usize, R)> = rows.by_ref().take(rows_per_band).collect();
        (!band.is_empty()).then_some(band)
    });
    for_each_band(bands, |band| {
        band.into_iter().for_each(|(y, row)| visit(y, row));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filling_rows_in_parallel_hands_each_row_its_own_index() {
        for (rows, row_len) in [(0, 3), (1, 1), (7, 3), (300, ELEMENTS_WORTH_A_THREAD / 64)] {
            let mut out = vec![(usize::MAX, usize::MAX); rows * row_len];
            fill_rows_in_parallel(&mut out, row_len, |y, row| {
                row.iter_mut().enumerate().for_each(|(x, o)| *o = (x, y));
            });
            for (i, &(x, y)) in out.iter().enumerate() {
                assert_eq!((x, y), (i % row_len, i / row_len));
            }
        }
    }

    #[test]
    fn every_row_is_visited_once_with_its_own_index() {
        for (rows, elements_per_row) in [(0, 3), (1, 1), (300, ELEMENTS_WORTH_A_THREAD / 64)] {
            let mut visited_as = vec![usize::MAX; rows];
            for_each_row_in_parallel(
                visited_as.iter_mut().collect(),
                elements_per_row,
                |y, slot| *slot = y,
            );
            assert!(visited_as.iter().copied().eq(0..rows));
        }
    }

    #[test]
    fn work_too_small_for_two_threads_runs_on_the_calling_one() {
        let caller = std::thread::current().id();
        let mut small = vec![0u8; ELEMENTS_WORTH_A_THREAD];
        for_each_row_band(&mut small, 256, |first_row, band| {
            assert_eq!((first_row, band.len()), (0, ELEMENTS_WORTH_A_THREAD));
            assert_eq!(std::thread::current().id(), caller);
        });
    }
}
