use crate::{State, tok, type_};
use prism_core::poison;
use prism_ml::ModelStore;
use prism_ml::bench::{BENCH_URL, BenchRow, BenchSpec};
use rune::{El, col, el, text};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const DIR: &str = "models-bench";

#[derive(Clone, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Idle,
    Loading,
    Choose(Vec<(String, u64)>),
    Downloading(u64, u64),
    Running,
    Done,
    Failed(String),
}

#[derive(Default)]
struct Shared {
    phase: Phase,
    spec: Option<Arc<BenchSpec>>,
    rows: Vec<BenchRow>,
    rev: u64,
}

pub(crate) struct Bench {
    store: Option<Arc<ModelStore>>,
    shared: Arc<Mutex<Shared>>,
    cancel: Arc<AtomicBool>,
    wake: crate::jobs::AppWake,
    seen: u64,
}

impl Bench {
    pub(crate) fn new(app_dir: Option<&std::path::Path>, wake: &crate::jobs::AppWake) -> Self {
        Self {
            store: app_dir.map(|d| Arc::new(ModelStore::new(d.join(DIR)))),
            shared: Arc::default(),
            cancel: Arc::default(),
            wake: wake.clone(),
            seen: 0,
        }
    }

    fn phase(&self) -> Phase {
        poison::lock(&self.shared).phase.clone()
    }

    pub(crate) fn busy(&self) -> bool {
        matches!(
            self.phase(),
            Phase::Loading | Phase::Downloading(..) | Phase::Running
        )
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.seen != poison::lock(&self.shared).rev || self.busy()
    }
}

pub(crate) fn poll(s: &mut State) -> crate::needs::Needs {
    let rev = poison::lock(&s.ai_bench.shared).rev;
    crate::needs::Needs::rebuild_if(std::mem::replace(&mut s.ai_bench.seen, rev) != rev)
}

fn start(s: &mut State) {
    let b = &mut s.ai_bench;
    let Some(store) = b.store.clone() else { return };
    if b.busy() {
        return;
    }
    {
        let mut sh = poison::lock(&b.shared);
        sh.phase = Phase::Loading;
        sh.rows.clear();
        sh.spec = None;
        sh.rev += 1;
    }
    let (shared, wake) = (b.shared.clone(), b.wake.clone());
    let spawned = crate::test_seam::spawn("prism-ai-bench", move || {
        let result = crate::guard(
            || BenchSpec::fetch(BENCH_URL).map_err(|e| e.to_string()),
            |e| e,
        );
        let mut sh = poison::lock(&shared);
        sh.phase = match result {
            Ok(spec) => {
                let models = (spec.groups().into_iter())
                    .map(|m| (m.to_string(), spec.missing_bytes(&store, m)))
                    .collect();
                sh.spec = Some(Arc::new(spec));
                Phase::Choose(models)
            }
            Err(e) => Phase::Failed(e),
        };
        sh.rev += 1;
        drop(sh);
        wake.wake();
    });
    if let Err(e) = spawned {
        let mut sh = poison::lock(&s.ai_bench.shared);
        sh.phase = Phase::Failed(e.to_string());
        sh.rev += 1;
    }
}

fn run_model(s: &mut State, model: &str) {
    let b = &mut s.ai_bench;
    let Some(store) = b.store.clone() else { return };
    let Some(spec) = poison::lock(&b.shared).spec.clone() else {
        return;
    };
    if b.busy() {
        return;
    }
    let model = model.to_string();
    b.cancel = Arc::default();
    {
        let mut sh = poison::lock(&b.shared);
        sh.phase = Phase::Downloading(0, spec.missing_bytes(&store, &model));
        sh.rows.clear();
        sh.rev += 1;
    }
    let (shared, cancel, app) = (b.shared.clone(), b.cancel.clone(), b.wake.clone());
    let wake = move || app.wake();
    let set = move |shared: &Mutex<Shared>, phase: Phase| {
        let mut sh = poison::lock(shared);
        sh.phase = phase;
        sh.rev += 1;
    };
    let spawned = crate::test_seam::spawn("prism-ai-bench", move || {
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
                    let mut sh = poison::lock(&shared);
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
        let mut sh = poison::lock(&s.ai_bench.shared);
        sh.phase = Phase::Failed(e.to_string());
        sh.rev += 1;
    }
}

fn cancel(s: &mut State) {
    prism_ml::cancel_now(&s.ai_bench.cancel);
}

fn remove_files(s: &mut State) {
    let removed = (s.ai_bench.store.as_ref()).map_or(Ok(()), |store| store.remove_everything());
    let mut sh = poison::lock(&s.ai_bench.shared);
    sh.phase = match removed {
        Ok(()) => Phase::Idle,
        Err(e) => Phase::Failed(e.to_string()),
    };
    sh.rows.clear();
    sh.rev += 1;
}

pub(crate) fn section(s: &State) -> Vec<El> {
    use crate::settings_ui::{Tone, action_row, group, info_row, section};
    let b = &s.ai_bench;
    let action = |f: fn(&mut State)| -> Option<crate::settings_ui::Press> {
        Some(Rc::new(move |s: &mut State, _: &mut rune::Tx| f(s)))
    };
    let about = "Runs a model from several files (full precision, half precision, 8-bit) on this device's CPU, GPU and NPU, and lists how long each took and how close its mask is to the full-precision CPU run. Downloads the chosen model's test files the first time.";
    let mut out = vec![section(s, "Performance test")];
    let Some(store) = &b.store else {
        out.push(group(
            s,
            vec![action_row(
                s,
                crate::ai_bench::keys::SETTINGS_AI_BENCH_RUN,
                "Run performance test",
                Some(about.into()),
                Tone::Plain,
                None,
            )],
        ));
        return out;
    };
    let shared = poison::lock(&b.shared);
    let busy = matches!(
        shared.phase,
        Phase::Loading | Phase::Downloading(..) | Phase::Running
    );
    let downloading = matches!(shared.phase, Phase::Downloading(..));
    let mut rows = vec![action_row(
        s,
        crate::ai_bench::keys::SETTINGS_AI_BENCH_RUN,
        "Run performance test",
        Some(about.into()),
        Tone::Plain,
        if busy { None } else { action(start) },
    )];
    if let Some(free) = store.dir().parent().and_then(prism_ml::free_bytes) {
        rows.push(info_row(
            s,
            "settings-ai-bench-free",
            "Free space",
            format!("{:.1} GB on this device", free as f64 / 1e9),
        ));
    }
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
        rows.push(info_row(s, "settings-ai-bench-status", "Status", st));
    }
    if let Phase::Choose(models) = &shared.phase {
        for (i, (name, bytes)) in models.iter().enumerate() {
            let detail = (*bytes > 0).then(|| format!("{:.0} MB to download", *bytes as f64 / 1e6));
            let name = name.clone();
            let label = format!("Test {name}");
            rows.push(action_row(
                s,
                &format!("settings-ai-bench-model-{i}"),
                &label,
                detail,
                Tone::Plain,
                Some(Rc::new(move |s: &mut State, _: &mut rune::Tx| {
                    run_model(s, &name)
                })),
            ));
        }
    }
    for (i, r) in shared.rows.iter().enumerate() {
        rows.push(result_row(i, r));
    }
    drop(shared);
    out.push(group(s, rows));
    if downloading {
        out.push(el().h(12.0));
        out.push(group(
            s,
            vec![action_row(
                s,
                "settings-ai-bench-cancel",
                "Cancel download",
                None,
                Tone::Plain,
                action(cancel),
            )],
        ));
    } else if !busy {
        out.push(el().h(12.0));
        out.push(group(
            s,
            vec![action_row(
                s,
                crate::ai_bench::keys::SETTINGS_AI_BENCH_REMOVE,
                "Remove test files",
                Some("Frees the space the test's downloads take.".into()),
                Tone::Danger,
                action(remove_files),
            )],
        ));
    }
    out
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
                secs(tm.median_s),
                secs(tm.first_s),
                secs(tm.load_s)
            );
            if let (Some(iou), Some(mae)) = (tm.iou, tm.mae) {
                let what = if tm.tiles.is_some() {
                    "band diff"
                } else {
                    "mean diff"
                };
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
        .px(16.0)
        .py(12.0)
        .gap(2.0)
        .child(
            text(r.label.clone())
                .font(rune::TextStyle::new(15.0, 500.0))
                .color(t.text),
        )
        .child(
            text(detail)
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        )
}

pub(crate) mod keys {
    pub(crate) const SETTINGS_AI_BENCH_REMOVE: &str = "settings-ai-bench-remove";
    pub(crate) const SETTINGS_AI_BENCH_RUN: &str = "settings-ai-bench-run";
}
