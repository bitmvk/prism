use crate::common;
use common::*;
use prism_core::io::LensInfo;
use prism_tools::lensfun;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn per_call(n: u32, mut f: impl FnMut()) -> Duration {
    f();
    let t = Instant::now();
    for _ in 0..n {
        f();
    }
    t.elapsed() / n
}

fn exif(camera: (&str, &str), lens: (&str, &str), focal: f32, f_number: f32) -> LensInfo {
    LensInfo {
        camera_make: camera.0.into(),
        camera_model: camera.1.into(),
        lens_make: lens.0.into(),
        lens_model: lens.1.into(),
        focal_length: Some(focal),
        f_number: Some(f_number),
        crop_factor: None,
    }
}

fn queries() -> [(&'static str, LensInfo); 3] {
    [
        (
            "a lens in the database",
            exif(("Sony", "NEX-7"), ("Sony", "E 16mm F2.8"), 16.0, 2.8),
        ),
        (
            "a lens it lacks",
            exif(
                ("Canon", "EOS 80D"),
                ("Sigma", "Imaginary 13mm F0.9"),
                13.0,
                0.9,
            ),
        ),
        (
            "a fixed-lens camera",
            exif(("Ricoh", "GR III"), ("", ""), 18.3, 2.8),
        ),
    ]
}

#[test]
#[ignore = "prints timings: cargo test --release -p prism-tools --test main lens_lookup:: -- --ignored --nocapture"]
fn lens_lookup_timings() {
    let _ = lensfun::db();
    for (name, info) in queries() {
        let t = per_call(200, || {
            drop(std::hint::black_box(lensfun::profile(&info, &[])))
        });
        println!("profile, {name}: {t:?}/call");
    }
    let as_large_as_the_database = Arc::new(lensfun::IndexedDb::of(lensfun::db().clone()));
    let user = [as_large_as_the_database.clone()];
    for (name, info) in queries() {
        let t = per_call(50, || {
            drop(std::hint::black_box(lensfun::profile(&info, &user)))
        });
        println!("profile beside a user file as large as the database, {name}: {t:?}/call");
    }
    let source = lensfun::LensProfileSource::over_the_builtin_database(Vec::new());
    for (name, info) in queries() {
        let t = per_call(200, || drop(std::hint::black_box(source.profile(&info))));
        println!("profile through the memo, {name}: {t:?}/call");
    }
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = keyed_engine();
    let t = per_call(20, || {
        lensfun::set_lens_profiles(&eng, &key, vec![as_large_as_the_database.clone(); 2])
    });
    println!("set_lens_profiles, two user files as large as the database: {t:?}/call");
}
