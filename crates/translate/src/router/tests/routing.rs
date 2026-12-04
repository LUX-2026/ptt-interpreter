//! 路由测试：模式路由/配置校验。

use super::*;

#[test]
fn cloud_and_local_modes_use_their_backend_and_stamp() {
    let h = harness(Mode::Cloud, "deepseek", None, false);
    let resp = block_on(h.r.route(Task::Translate, &req())).unwrap();
    assert_eq!(
        (resp.backend.as_str(), resp.model.as_str()),
        ("deepseek", "deepseek-chat")
    );
    assert_eq!((h.cloud.calls(), h.local.calls()), (1, 0));
    let h = harness(Mode::Local, "ollama", None, false);
    block_on(h.r.route(Task::Translate, &req())).unwrap();
    assert_eq!((h.cloud.calls(), h.local.calls()), (0, 1));
}

#[test]
fn config_validation() {
    let mk = |mode, p: &str, f: Option<&str>| {
        let mut b: HashMap<String, Arc<dyn Translator>> = HashMap::new();
        b.insert("deepseek".into(), Arc::new(FakeTranslator::new(vec![])));
        b.insert("ollama".into(), Arc::new(FakeTranslator::new(vec![])));
        LlmRouter::new(
            RouterConfig {
                tasks: vec![(
                    Task::Translate,
                    TaskRoute {
                        mode,
                        primary: p.into(),
                        fallback: f.map(Into::into),
                    },
                )],
                ..RouterConfig::default()
            },
            specs(),
            b,
            Arc::new(ManualClock::new(0)),
            Arc::new(RecordingSleeper::default()),
            Arc::new(|| 0.0),
        )
        .err()
    };
    assert_eq!(
        mk(Mode::Cloud, "ollama", None),
        Some(RouterConfigError::ModeMismatch(Task::Translate))
    );
    assert_eq!(
        mk(Mode::Local, "deepseek", None),
        Some(RouterConfigError::ModeMismatch(Task::Translate))
    );
    assert_eq!(
        mk(Mode::PrimaryFallback, "deepseek", None),
        Some(RouterConfigError::ModeMismatch(Task::Translate))
    );
    assert_eq!(
        mk(Mode::Cloud, "nope", None),
        Some(RouterConfigError::UnknownBackend("nope".into()))
    );
    assert!(mk(Mode::PrimaryFallback, "ollama", Some("deepseek")).is_none());
}

fn route_cfg(mode: Mode, primary: &str) -> RouterConfig {
    RouterConfig {
        tasks: vec![(
            Task::Translate,
            TaskRoute {
                mode,
                primary: primary.into(),
                fallback: None,
            },
        )],
        ..RouterConfig::default()
    }
}

/// R-B1：没被任何任务引用的后端（哪怕是 http:// 或非回环本地地址）不拖垮路由器；被引用的才校验，且错误带固定原因标签。
#[test]
fn only_referenced_backends_are_transport_checked() {
    let mut sp = specs();
    sp[1].base_url = "http://10.1.1.1:11434/".into(); // 没被引用的“本地”后端写了局域网地址
    let mut b: HashMap<String, Arc<dyn Translator>> = HashMap::new();
    b.insert("deepseek".into(), Arc::new(FakeTranslator::new(vec![])));
    b.insert("ollama".into(), Arc::new(FakeTranslator::new(vec![])));
    let build = |sp: Vec<BackendSpec>, b: HashMap<String, Arc<dyn Translator>>| {
        LlmRouter::new(
            route_cfg(Mode::Cloud, "deepseek"),
            sp,
            b,
            Arc::new(ManualClock::new(0)),
            Arc::new(RecordingSleeper::default()),
            Arc::new(|| 0.0),
        )
        .err()
    };
    assert_eq!(build(sp.clone(), b.clone()), None, "未引用的后端不参与校验");
    sp[0].base_url = "http://lan-gw.example/v1/".into();
    let e = build(sp, b).expect("被引用的云后端 http 仍要拒绝");
    assert_eq!(e, RouterConfigError::InsecureCloud("deepseek".into()));
    assert_eq!(e.reason(), "insecure_cloud");
}

#[test]
fn remote_local_backend_is_rejected() {
    let mut sp = specs();
    sp[1].base_url = "http://10.1.1.1:11434/".into();
    let mut b: HashMap<String, Arc<dyn Translator>> = HashMap::new();
    b.insert("ollama".into(), Arc::new(FakeTranslator::new(vec![])));
    let e = LlmRouter::new(
        route_cfg(Mode::Local, "ollama"),
        sp,
        b,
        Arc::new(ManualClock::new(0)),
        Arc::new(RecordingSleeper::default()),
        Arc::new(|| 0.0),
    )
    .err();
    assert_eq!(
        e,
        Some(RouterConfigError::NonLoopbackLocal("ollama".into()))
    );
}

/// P3-v2-11-1：云后端 base_url 必须是 https（回环地址除外）。
#[test]
fn cloud_backend_over_plain_http_is_rejected_but_loopback_is_allowed() {
    let mk = |url: &str| {
        let mut sp = specs();
        sp[0].base_url = url.into();
        let mut b: HashMap<String, Arc<dyn Translator>> = HashMap::new();
        b.insert("deepseek".into(), Arc::new(FakeTranslator::new(vec![])));
        LlmRouter::new(
            route_cfg(Mode::Cloud, "deepseek"),
            sp,
            b,
            Arc::new(ManualClock::new(0)),
            Arc::new(RecordingSleeper::default()),
            Arc::new(|| 0.0),
        )
        .err()
    };
    assert_eq!(
        mk("http://api.example.com/v1/"),
        Some(RouterConfigError::InsecureCloud("deepseek".into()))
    );
    assert_eq!(mk("https://api.example.com/v1/"), None);
    assert_eq!(
        mk("http://127.0.0.1:8080/v1/"),
        None,
        "本机代理/测试服务器放行"
    );
}

#[test]
fn route_backend_pins_the_named_backend() {
    // 常规路由（Cloud）会走 deepseek；积压降级直连要固定发到 ollama。
    let h = harness(Mode::Cloud, "deepseek", None, false);
    let r = block_on(h.r.route_backend(Task::Translate, "ollama", &req()));
    assert!(r.is_ok(), "直连后端应成功");
    assert_eq!(h.local.calls(), 1, "请求发到指定后端");
    assert_eq!(h.cloud.calls(), 0, "主后端不参与");

    // 后端不在配置里：未配置错误，不发请求。
    let h = harness(Mode::Cloud, "deepseek", None, false);
    let e = block_on(h.r.route_backend(Task::Translate, "missing", &req())).unwrap_err();
    assert_eq!(e.kind, TrKind::Unconfigured);
    assert_eq!(h.local.calls() + h.cloud.calls(), 0);
}
