//! Settings' AI masks performance test: fetches the test spec ([`prism_ml::bench`]), offers
//! its models, then downloads the chosen model's files into their own folder (apart from the
//! user's models) and runs each on the accelerators it suits, listing how long it took and
//! how close its mask is to the model's reference run. A testing tool: it shows what this
//! device's CPU, GPU and NPU can do.

use crate::{State, tok, type_};
use prism_ml::ModelStore;
use prism_ml::bench::{BENCH_URL, BenchRow, BenchSpec};
use rune::{El, Waker, col, row, text};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Where the test's files go, beside the models folder.
const DIR: &str = "models-bench";

/// Where the test is, shared with its worker thread.
#[derive(Clone, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Idle,
    Loading,
    /// The spec is in: pick a model (its name and the bytes it still needs).
    Choose(Vec<(String, u64)>),
    /// Bytes done and total.
    Downloading(u64, u64),
    Running,
    Done,
    Failed(String),
}

#[derive(Default)]
struct Shared {
    phase: Phase,
    /// The fetched spec, while choosing and running.
    spec: Option<Arc<BenchSpec>>,
    rows: Vec<BenchRow>,
    /// Counts changes, so the UI redraws on each ([`poll`]).
    rev: u64,
}

pub(crate) struct Bench {
    /// `None` without an app folder.
    store: Option<Arc<ModelStore>>,
    shared: Arc<Mutex<Shared>>,
    cancel: Arc<AtomicBool>,
    waker: Option<Waker>,
    /// The `Shared::rev` last drawn.
    seen: u64,
}

impl Bench {
    pub(crate) fn new(app_dir: Option<&std::path::Path>) -> Self {
        Self {
            store: app_dir.map(|d| Arc::new(ModelStore::new(d.join(DIR)))),
            shared: Arc::default(),
            cancel: Arc::default(),
            waker: None,
            seen: 0,
        }
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    fn phase(&self) -> Phase {
        lock(&self.shared).phase.clone()
    }

    /// The test is downloading or running (Settings redraws as it moves).
    pub(crate) fn busy(&self) -> bool {
        matches!(
            self.phase(),
            Phase::Loading | Phase::Downloading(..) | Phase::Running
        )
    }
}

/// Whether the test moved since it was last drawn.
pub(crate) fn poll(s: &mut State) -> bool {
    let rev = lock(&s.ai_bench.shared).rev;
    std::mem::replace(&mut s.ai_bench.seen, rev) != rev
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Fetches the spec on a worker thread, then offers its models ([`Phase::Choose`]).
fn start(s: &mut State) {
    let b = &mut s.ai_bench;
    let Some(store) = b.store.clone() else { return };
    if b.busy() {
        return;
    }
    {
        let mut sh = lock(&b.shared);
        sh.phase = Phase::Loading;
        sh.rows.clear();
        sh.spec = None;
        sh.rev += 1;
    }
    let (shared, waker) = (b.shared.clone(), b.waker.clone());
    let spawned = std::thread::Builder::new()
        .name("prism-ai-bench".into())
        .spawn(move || {
            let result = crate::guard(
                || BenchSpec::fetch(BENCH_URL).map_err(|e| e.to_string()),
                |e| e,
            );
            let mut sh = lock(&shared);
            sh.phase = match result {
                Ok(spec) => {
                    let models = (spec.models().into_iter())
                        .map(|m| (m.to_string(), spec.missing_bytes(&store, m)))
                        .collect();
                    sh.spec = Some(Arc::new(spec));
                    Phase::Choose(models)
                }
                Err(e) => Phase::Failed(e),
            };
            sh.rev += 1;
            drop(sh);
            if let Some(w) = &waker {
                w();
            }
        });
    if let Err(e) = spawned {
        let mut sh = lock(&s.ai_bench.shared);
        sh.phase = Phase::Failed(e.to_string());
        sh.rev += 1;
    }
}

/// Tests `model` on a worker thread: its downloads, then every run.
fn run_model(s: &mut State, model: &str) {
    let b = &mut s.ai_bench;
    let Some(store) = b.store.clone() else { return };
    let Some(spec) = lock(&b.shared).spec.clone() else {
        return;
    };
    if b.busy() {
        return;
    }
    let model = model.to_string();
    b.cancel = Arc::default();
    {
        let mut sh = lock(&b.shared);
        sh.phase = Phase::Downloading(0, spec.missing_bytes(&store, &model));
        sh.rows.clear();
        sh.rev += 1;
    }
    let (shared, cancel, waker) = (b.shared.clone(), b.cancel.clone(), b.waker.clone());
    let wake = move || {
        if let Some(w) = &waker {
            w();
        }
    };
    let set = move |shared: &Mutex<Shared>, phase: Phase| {
        let mut sh = lock(shared);
        sh.phase = phase;
        sh.rev += 1;
    };
    let spawned = std::thread::Builder::new()
        .name("prism-ai-bench".into())
        .spawn(move || {
            let result = crate::guard(
                || -> Result<(), String> {
                    let last = std::sync::atomic::AtomicU64::new(u64::MAX);
                    let progress = |done: u64, total: u64| {
                        set(&shared, Phase::Downloading(done, total));
                        let step = (done * 100).checked_div(total).unwrap_or(0);
                        if last.swap(step, Ordering::Relaxed) != step {
                            wake();
                        }
                    };
                    spec.download(&store, &model, &progress, &cancel)
                        .map_err(|e| e.to_string())?;
                    set(&shared, Phase::Running);
                    wake();
                    spec.run(&store, &model, &mut |r| {
                        let mut sh = lock(&shared);
                        sh.rows.push(r);
                        sh.rev += 1;
                        drop(sh);
                        wake();
                    })
                    .map_err(|e| e.to_string())
                },
                |e| e,
            );
            set(
                &shared,
                match result {
                    Ok(()) => Phase::Done,
                    Err(e) => Phase::Failed(e),
                },
            );
            wake();
        });
    if let Err(e) = spawned {
        let mut sh = lock(&s.ai_bench.shared);
        sh.phase = Phase::Failed(e.to_string());
        sh.rev += 1;
    }
}

/// Stops a download (a run in progress finishes its current file).
fn cancel(s: &mut State) {
    s.ai_bench.cancel.store(true, Ordering::Relaxed);
}

/// Deletes the test's downloaded files.
fn remove_files(s: &mut State) {
    if let Some(store) = &s.ai_bench.store {
        let _ = std::fs::remove_dir_all(store.dir());
    }
    let mut sh = lock(&s.ai_bench.shared);
    sh.phase = Phase::Idle;
    sh.rows.clear();
    sh.rev += 1;
}

/// The Performance test part of Settings' AI masks section.
pub(crate) fn section(s: &State) -> El {
    let t = tok::theme(true);
    let b = &s.ai_bench;
    let mut c = col()
        .key("settings-ai-bench")
        .w_full()
        .pt(12.0)
        .gap(4.0)
        .child(text("Performance test").font(type_::TITLE).color(t.text))
        .child(
            text("Runs a model from several files (full precision, half precision, 8-bit) on this device's CPU, GPU and NPU, and lists how long each took and how close its mask is to the full-precision CPU run. Downloads the chosen model's test files the first time.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    let Some(store) = &b.store else {
        return c;
    };
    // The app's folder (the test's own may not exist yet).
    if let Some(free) = store.dir().parent().and_then(prism_ml::free_bytes) {
        c = c.child(
            text(format!("{:.1} GB free on this device", free as f64 / 1e9))
                .key("settings-ai-bench-free")
                .font(type_::LABEL)
                .color(t.text_secondary),
        );
    }
    let shared = lock(&b.shared);
    let status = match &shared.phase {
        Phase::Idle => None,
        Phase::Loading => Some("Getting the test…".to_string()),
        Phase::Choose(_) => Some("Choose a model to test".to_string()),
        Phase::Downloading(done, total) => Some(format!(
            "Downloading test files: {:.0} of {:.0} MB",
            *done as f64 / 1e6,
            *total as f64 / 1e6
        )),
        Phase::Running => Some("Running… (the screen may stall while a model loads)".into()),
        Phase::Done => Some("Done".into()),
        Phase::Failed(e) => Some(format!("The test stopped: {e}")),
    };
    if let Some(st) = status {
        c = c.child(
            text(st)
                .key("settings-ai-bench-status")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    if let Phase::Choose(models) = &shared.phase {
        for (i, (name, bytes)) in models.iter().enumerate() {
            let label = if *bytes == 0 {
                name.clone()
            } else {
                format!("{name} · {:.0} MB to download", *bytes as f64 / 1e6)
            };
            let name = name.clone();
            c = c.child(
                row().w_full().py(2.0).child(
                    crate::segment_button(format!("settings-ai-bench-model-{i}"), &label, false)
                        .on_press(move |s: &mut State| run_model(s, &name)),
                ),
            );
        }
    }
    for (i, r) in shared.rows.iter().enumerate() {
        c = c.child(result_row(i, r));
    }
    let busy = matches!(
        shared.phase,
        Phase::Loading | Phase::Downloading(..) | Phase::Running
    );
    let downloading = matches!(shared.phase, Phase::Downloading(..));
    drop(shared);
    let run = crate::segment_button("settings-ai-bench-run".into(), "Run test", false);
    let mut buttons = row().w_full().gap(8.0).py(4.0);
    buttons = buttons.child(if busy {
        run.disabled(true)
    } else {
        run.on_press(start)
    });
    if downloading {
        buttons = buttons.child(
            crate::segment_button("settings-ai-bench-cancel".into(), "Cancel", false)
                .on_press(cancel),
        );
    } else if !busy {
        buttons = buttons.child(
            crate::segment_button(
                "settings-ai-bench-remove".into(),
                "Remove test files",
                false,
            )
            .on_press(remove_files),
        );
    }
    c.child(buttons)
}

fn result_row(i: usize, r: &BenchRow) -> El {
    let t = tok::theme(true);
    let secs = |v: f32| {
        if v < 1.0 {
            format!("{:.0} ms", v * 1000.0)
        } else {
            format!("{v:.1} s")
        }
    };
    let detail = match &r.result {
        Ok(tm) => {
            let per = match tm.tiles {
                Some(n) => format!(" per tile ({n} tiles)"),
                None => String::new(),
            };
            let mut d = format!(
                "median {}{per} · first {} · load {}",
                secs(tm.median),
                secs(tm.first),
                secs(tm.load)
            );
            if let (Some(iou), Some(mae)) = (tm.iou, tm.mae) {
                let what = if tm.tiles.is_some() { "band diff" } else { "mean diff" };
                d += &format!("\nIoU {iou:.3} · {what} {mae:.4}");
            }
            if tm.fully_accelerated == Some(false) {
                d += "\nsome ops fell back to the CPU";
            }
            d
        }
        Err(e) => format!("failed: {e}"),
    };
    col()
        .key(format!("settings-ai-bench-row-{i}"))
        .w_full()
        .py(6.0)
        .gap(2.0)
        .child(text(r.label.clone()).font(type_::BODY).color(t.text))
        .child(
            text(detail)
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        )
}
