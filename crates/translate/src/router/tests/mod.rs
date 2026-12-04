use super::*;
use crate::block_on;
use crate::fake::{FakeTranslator, ManualClock, RecordingSleeper, Step};

struct H {
    r: LlmRouter,
    clock: Arc<ManualClock>,
    cloud: Arc<FakeTranslator>,
    local: Arc<FakeTranslator>,
}

fn req() -> TranslateRequest {
    probe_request()
}

fn specs() -> Vec<BackendSpec> {
    let s = |n: &str, k: &str, u: &str, m: &str| BackendSpec {
        name: n.into(),
        kind: k.into(),
        base_url: u.into(),
        model: m.into(),
    };
    vec![
        s(
            "deepseek",
            "deepseek",
            "https://api.deepseek.com/v1/",
            "deepseek-chat",
        ),
        s("ollama", "ollama", "http://127.0.0.1:11434/", "qwen3:4b"),
    ]
}

fn harness(mode: Mode, primary: &str, fallback: Option<&str>, strict: bool) -> H {
    let clock = Arc::new(ManualClock::new(1_000));
    let cloud = Arc::new(FakeTranslator::new(vec![]));
    let local = Arc::new(FakeTranslator::new(vec![]));
    harness_with(mode, primary, fallback, strict, clock, cloud, local)
}

fn harness_with(
    mode: Mode,
    primary: &str,
    fallback: Option<&str>,
    strict: bool,
    clock: Arc<ManualClock>,
    cloud: Arc<FakeTranslator>,
    local: Arc<FakeTranslator>,
) -> H {
    let mut backends: HashMap<String, Arc<dyn Translator>> = HashMap::new();
    backends.insert("deepseek".into(), cloud.clone());
    backends.insert("ollama".into(), local.clone());
    let cfg = RouterConfig {
        tasks: vec![(
            Task::Translate,
            TaskRoute {
                mode,
                primary: primary.into(),
                fallback: fallback.map(Into::into),
            },
        )],
        never_cloud_fallback: strict,
        ..RouterConfig::default()
    };
    let r = LlmRouter::new(
        cfg,
        specs(),
        backends,
        clock.clone(),
        Arc::new(RecordingSleeper::default()),
        Arc::new(|| 0.5),
    )
    .unwrap();
    H {
        r,
        clock,
        cloud,
        local,
    }
}

fn down(kind: TrKind) -> FakeTranslator {
    FakeTranslator::new(vec![]).with_fallback(Step::err(TranslateError::new(kind)))
}

fn pf(cloud: FakeTranslator, local: FakeTranslator, primary: &str, strict: bool) -> H {
    let fb = if primary == "deepseek" {
        "ollama"
    } else {
        "deepseek"
    };
    harness_with(
        Mode::PrimaryFallback,
        primary,
        Some(fb),
        strict,
        Arc::new(ManualClock::new(1_000)),
        Arc::new(cloud),
        Arc::new(local),
    )
}

mod budget;
mod failover;
mod misc;
mod net_backend;
mod offline_retry;
mod routing;
