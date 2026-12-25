use prism_core::engine::{KeepWarming, PipelinesWarmed};
use prism_core::io::Cfa;
use prism_core::{Engine, ToolId};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) const PIPELINE_WARM_UP_THREAD: &str = "prism-warm-pipelines";

pub(crate) const THE_APP_WARMS_ITS_PIPELINES: bool = cfg!(not(test));

const A_BUSY_ENGINE_IS_ASKED_AGAIN_AFTER: Duration = Duration::from_millis(30);

const MOSAIC_MOST_PHOTOS_OPEN_WITH: &str = "RGGB";

pub(crate) const STACK_TOOLS_OPENED_FIRST: [&str; 6] = [
    "bitmvk.tone",
    "bitmvk.white_balance",
    "bitmvk.presence",
    "bitmvk.sharpen",
    "bitmvk.color_grading",
    "bitmvk.hsl",
];

pub(crate) struct PipelineWarmUp {
    stopped: Arc<AtomicBool>,
}

impl PipelineWarmUp {
    pub(crate) fn start(eng: Arc<Engine>, wake: crate::jobs::AppWake) -> Self {
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        if let Err(e) = std::thread::Builder::new()
            .name(PIPELINE_WARM_UP_THREAD.into())
            .spawn(move || warm_then_wake_the_app_to_put_the_pipelines_on_disk(&eng, &stop, &wake))
        {
            eprintln!("prism: the pipeline warm-up did not start: {e}");
        }
        Self { stopped }
    }
}

impl Drop for PipelineWarmUp {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

impl crate::State {
    pub(crate) fn warm_the_pipelines_of_the_new_engine(&mut self) {
        self.pipeline_warm_up = (self.engine.cloned())
            .filter(|_| THE_APP_WARMS_ITS_PIPELINES)
            .map(|eng| PipelineWarmUp::start(eng, self.wake.clone()));
    }

    pub(crate) fn stop_warming_the_pipelines(&mut self) {
        self.pipeline_warm_up = None;
    }
}

pub(crate) struct ToolsToWarm {
    pub(crate) alone: Vec<ToolId>,
    pub(crate) edited_together: Vec<Vec<ToolId>>,
}

pub(crate) fn tools_to_warm(eng: &Engine) -> ToolsToWarm {
    let demosaic = (eng
        .demosaic_tools(&Cfa::bayer(MOSAIC_MOST_PHOTOS_OPEN_WITH))
        .first())
    .map(|def| def.id.clone());
    let raw_tools = crate::open::DEFAULT_RAW_TOOLS.map(ToolId::new);
    let stack_tools = STACK_TOOLS_OPENED_FIRST.map(ToolId::new);
    ToolsToWarm {
        edited_together: every_pair_as_the_stack_orders_it(eng, &stack_tools),
        alone: demosaic
            .into_iter()
            .chain(raw_tools)
            .chain(stack_tools)
            .collect(),
    }
}

fn every_pair_as_the_stack_orders_it(eng: &Engine, opened_first: &[ToolId]) -> Vec<Vec<ToolId>> {
    let registry = eng.registry();
    (opened_first.iter().enumerate())
        .flat_map(|(nth, earlier)| {
            opened_first[nth + 1..].iter().map(move |later| {
                if crate::stack::usually_comes_before(registry, later, earlier) {
                    vec![later.clone(), earlier.clone()]
                } else {
                    vec![earlier.clone(), later.clone()]
                }
            })
        })
        .collect()
}

fn warm_then_wake_the_app_to_put_the_pipelines_on_disk(
    eng: &Engine,
    stopped: &AtomicBool,
    wake: &crate::jobs::AppWake,
) {
    let warmed = crate::render::guard(
        || Ok(warm_while_the_engine_is_quiet(eng, stopped)),
        |panic| panic,
    );
    wake_the_app_to_put_the_pipelines_on_disk(warmed, stopped, wake);
}

fn wake_the_app_to_put_the_pipelines_on_disk(
    warmed: Result<PipelinesWarmed, String>,
    stopped: &AtomicBool,
    wake: &crate::jobs::AppWake,
) {
    let compiled_pipelines = match warmed {
        Ok(warmed) => warmed.compiled > 0,
        Err(panic) => {
            eprintln!("prism: the pipeline warm-up panicked: {panic}");
            true
        }
    };
    if compiled_pipelines
        && !stopped.load(Ordering::Acquire)
        && let Err(panic) = crate::render::guard(
            || {
                wake.wake();
                Ok(())
            },
            |panic| panic,
        )
    {
        eprintln!("prism: the pipeline warm-up's waker panicked: {panic}");
    }
}

fn warm_while_the_engine_is_quiet(eng: &Engine, stopped: &AtomicBool) -> PipelinesWarmed {
    let started = Instant::now();
    let tools = tools_to_warm(eng);
    let warmed = eng.warm_the_pipelines_of(&tools.alone, &tools.edited_together, &|| {
        wait_until_the_engine_is_quiet(eng, stopped)
    });
    crate::diag::log(format!(
        "pipelines_warmed compiled={} panicked={} stopped_early={} ms={}",
        warmed.compiled,
        warmed.panicked,
        warmed.stopped_early,
        started.elapsed().as_millis()
    ));
    warmed
}

fn wait_until_the_engine_is_quiet(eng: &Engine, stopped: &AtomicBool) -> KeepWarming {
    loop {
        if stopped.load(Ordering::Acquire) || eng.is_gpu_lost() {
            return KeepWarming::StopNow;
        }
        if !eng.is_rendering() {
            return KeepWarming::Yes;
        }
        std::thread::sleep(A_BUSY_ENGINE_IS_ASKED_AGAIN_AFTER);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn an_engine() -> Arc<Engine> {
        Arc::new(
            crate::engine_host::make_engine(prism_core::testing::gpu())
                .expect("an engine")
                .engine,
        )
    }

    #[test]
    fn every_tool_the_warm_up_names_is_built_in() {
        let eng = an_engine();
        let tools = tools_to_warm(&eng);
        assert_eq!(
            tools.alone.len(),
            1 + crate::open::DEFAULT_RAW_TOOLS.len() + STACK_TOOLS_OPENED_FIRST.len(),
            "a demosaic for Bayer photos leads the list"
        );
        for tool in tools
            .alone
            .iter()
            .chain(tools.edited_together.iter().flatten())
        {
            assert!(eng.registry().tool(tool).is_some(), "{tool:?} is built in");
        }
    }

    #[test]
    fn two_tools_are_warmed_together_in_the_order_the_stack_puts_them() {
        let eng = an_engine();
        let together = tools_to_warm(&eng).edited_together;
        let pair = |first: &str, second: &str| vec![ToolId::new(first), ToolId::new(second)];
        assert!(
            together.contains(&pair("bitmvk.white_balance", "bitmvk.tone")),
            "white balance is advised to sit before tone, though tone is opened first"
        );
        assert!(
            together.contains(&pair("bitmvk.tone", "bitmvk.presence")),
            "presence is advised to sit after tone"
        );
        assert!(
            !together.contains(&pair("bitmvk.tone", "bitmvk.white_balance")),
            "a pair is warmed in one order only"
        );
        let pairs_of_the_tools_opened_first =
            STACK_TOOLS_OPENED_FIRST.len() * (STACK_TOOLS_OPENED_FIRST.len() - 1) / 2;
        assert_eq!(together.len(), pairs_of_the_tools_opened_first);
    }

    #[test]
    fn the_warm_up_compiles_the_pipelines_of_the_tools_it_names() {
        let warmed = warm_while_the_engine_is_quiet(&an_engine(), &AtomicBool::new(false));
        assert!(!warmed.stopped_early);
        assert_eq!(warmed.panicked, 0);
        assert!(
            warmed.compiled > STACK_TOOLS_OPENED_FIRST.len(),
            "{warmed:?}"
        );
    }

    #[test]
    fn a_warm_up_let_go_compiles_nothing_more() {
        let let_go = AtomicBool::new(true);
        let warmed = warm_while_the_engine_is_quiet(&an_engine(), &let_go);
        assert_eq!(
            warmed,
            PipelinesWarmed {
                compiled: 0,
                panicked: 0,
                stopped_early: true
            }
        );
    }

    #[test]
    fn dropping_the_warm_up_lets_its_thread_go() {
        let warm_up = PipelineWarmUp::start(an_engine(), crate::jobs::AppWake::default());
        let stopped = warm_up.stopped.clone();
        assert!(!stopped.load(Ordering::Acquire));
        drop(warm_up);
        assert!(stopped.load(Ordering::Acquire));
    }

    fn times_the_app_is_woken_by(warm: impl FnOnce(&crate::jobs::AppWake)) -> usize {
        let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let wake = crate::jobs::AppWake::default();
        let count = woken.clone();
        wake.attach(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        warm(&wake);
        woken.load(Ordering::SeqCst)
    }

    #[test]
    fn a_warm_up_that_compiled_pipelines_wakes_the_app_once_to_put_them_on_disk() {
        let woken = times_the_app_is_woken_by(|wake| {
            warm_then_wake_the_app_to_put_the_pipelines_on_disk(
                &an_engine(),
                &AtomicBool::new(false),
                wake,
            )
        });
        assert_eq!(woken, 1);
    }

    #[test]
    fn a_warm_up_let_go_before_it_compiled_leaves_the_app_asleep() {
        let woken = times_the_app_is_woken_by(|wake| {
            warm_then_wake_the_app_to_put_the_pipelines_on_disk(
                &an_engine(),
                &AtomicBool::new(true),
                wake,
            )
        });
        assert_eq!(woken, 0);
    }

    #[test]
    fn a_warm_up_let_go_after_it_compiled_some_pipelines_leaves_the_app_asleep() {
        let warmed = PipelinesWarmed {
            compiled: 3,
            panicked: 0,
            stopped_early: true,
        };
        let woken = times_the_app_is_woken_by(|wake| {
            wake_the_app_to_put_the_pipelines_on_disk(Ok(warmed), &AtomicBool::new(true), wake)
        });
        assert_eq!(woken, 0);
    }

    const TOOLS_THE_FIRST_EDIT_MOVES: [(&str, &str, f32); 3] = [
        ("bitmvk.tone", "tone.exposure", 0.4),
        ("bitmvk.presence", "presence.clarity", 20.0),
        ("bitmvk.sharpen", "amount", 80.0),
    ];

    #[test]
    #[ignore]
    fn perf_the_first_tool_render_with_and_without_the_warm_up() {
        use prism_core::render::{Display, Render};
        let first_render_ms = |eng: &Engine| {
            let (w, h) = (1024u32, 768u32);
            let data = (0..w * h)
                .map(|i| 0.1 + 0.6 * (i % w) as f32 / w as f32)
                .collect();
            let (_source, mut rec) = eng
                .add_source(prism_core::testing::mosaic_texels_source(
                    "warm-perf",
                    prism_core::Size::new(w, h),
                    Cfa::bayer(MOSAIC_MOST_PHOTOS_OPEN_WITH),
                    data,
                ))
                .expect("a source");
            rec.edit(eng.registry(), |rec| {
                crate::open::add_default_raw_tools(eng, rec, &crate::open::DEFAULT_RAW_TOOLS)
            });
            for (tool, param, value) in TOOLS_THE_FIRST_EDIT_MOVES {
                let def = eng
                    .registry()
                    .tool(&ToolId::new(tool))
                    .expect("built in")
                    .clone();
                let inst = rec.instance(&def);
                let id = inst.id();
                rec.edit(eng.registry(), |rec| {
                    rec.push(prism_core::Place::Stack, prism_core::StackEntry::Tool(inst))
                });
                let path = prism_core::ParamPath::parse(param).expect("a param path");
                eng.set_param(
                    prism_core::tool::Caller::Gesture,
                    &mut rec,
                    id,
                    &path,
                    prism_core::ParamValue::Float(value),
                )
                .expect("the param is set");
            }
            let started = Instant::now();
            eng.render(
                &rec,
                &Render::preview(
                    prism_core::RenderRequest::full(prism_core::RenderScale::SOURCE),
                    prism_core::render::NEVER_STALE,
                ),
                Display,
            )
            .expect("the photo renders");
            eng.gpu().wait().expect("the GPU finishes");
            started.elapsed().as_secs_f64() * 1000.0
        };
        let cold = an_engine();
        let cold_ms = first_render_ms(&cold);
        let warmed_engine = an_engine();
        let started = Instant::now();
        let warmed = warm_while_the_engine_is_quiet(&warmed_engine, &AtomicBool::new(false));
        let warm_up_ms = started.elapsed().as_secs_f64() * 1000.0;
        let warm_ms = first_render_ms(&warmed_engine);
        eprintln!(
            "PIPELINE_WARM_UP: warm-up {warm_up_ms:.1} ms for {} pipelines | first render cold {cold_ms:.1} ms, after the warm-up {warm_ms:.1} ms | {:?}",
            warmed.compiled,
            warmed_engine.gpu().device.adapter_info().name
        );
    }
}
