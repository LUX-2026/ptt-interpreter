//! 路由测试：在途重发/预检/未配置。

use super::*;

#[test]
fn inflight_resend_once_on_network_path_change() {
    // 第一次调用（含重试）因网络失败，期间路径变化 → 整体重发一次且成功。
    struct Flip {
        router: Mutex<Option<Arc<LlmRouter>>>,
        inner: FakeTranslator,
    }
    impl Translator for Flip {
        fn translate<'a>(
            &'a self,
            req: &'a TranslateRequest,
        ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
            if self.inner.calls() == 0 {
                if let Some(r) = lk(&self.router).as_ref() {
                    r.network_path_changed();
                }
            }
            self.inner.translate(req)
        }
    }
    let flip = Arc::new(Flip {
        router: Mutex::new(None),
        inner: FakeTranslator::new(vec![
            Step::err(net_error(NetFault::Proxy)),
            Step::err(net_error(NetFault::Proxy)),
            Step::err(net_error(NetFault::Proxy)),
            Step::ok("ok"),
        ]),
    });
    let mut b: HashMap<String, Arc<dyn Translator>> = HashMap::new();
    b.insert("deepseek".into(), flip.clone());
    let r = Arc::new(
        LlmRouter::new(
            RouterConfig {
                tasks: vec![(
                    Task::Translate,
                    TaskRoute {
                        mode: Mode::Cloud,
                        primary: "deepseek".into(),
                        fallback: None,
                    },
                )],
                ..RouterConfig::default()
            },
            specs().into_iter().take(1).collect(),
            b,
            Arc::new(ManualClock::new(0)),
            Arc::new(RecordingSleeper::default()),
            Arc::new(|| 0.0),
        )
        .unwrap(),
    );
    *lk(&flip.router) = Some(r.clone());
    // 仅第一次底层调用时触发路径变化；整轮重试失败后因路径变化重发一次并成功。
    let t = r.translator(Task::Translate);
    let out = block_on(t.translate(&req()));
    assert_eq!(out.unwrap().text, "ok");
    assert_eq!(flip.inner.calls(), 4);
}

#[test]
fn preflight_reports_each_backend() {
    let h = pf(
        down(TrKind::Auth),
        FakeTranslator::new(vec![]),
        "deepseek",
        false,
    );
    let items = block_on(h.r.preflight(Task::Translate));
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].result, Err(ptt_core::ErrorCode::TrAuth));
    assert_eq!(items[1].result, Ok(()));
    h.r.set_online(false);
    let items = block_on(h.r.preflight(Task::Translate));
    assert_eq!(items[0].result, Err(ptt_core::ErrorCode::TrNet));
    assert_eq!(items[1].result, Ok(()));
}

#[test]
fn unrouted_task_is_unconfigured() {
    let h = harness(Mode::Cloud, "deepseek", None, false);
    let e = block_on(h.r.route(Task::Minutes, &req())).unwrap_err();
    assert_eq!(e.kind, TrKind::Unconfigured);
}

/// 系统翻译离线可用：测试连接不得把它当云后端拦掉（P3）。
#[test]
fn test_backend_allows_offline_system_mt_but_blocks_offline_cloud() {
    let sys = Arc::new(FakeTranslator::new(vec![Step::ok("系统译文")]));
    let mut b: HashMap<String, Arc<dyn Translator>> = HashMap::new();
    b.insert("sysmt".into(), sys);
    b.insert("deepseek".into(), Arc::new(FakeTranslator::new(vec![])));
    let specs = vec![
        BackendSpec {
            name: "sysmt".into(),
            kind: "system_mt".into(),
            base_url: String::new(),
            model: "system_mt".into(),
        },
        BackendSpec {
            name: "deepseek".into(),
            kind: "deepseek".into(),
            base_url: "https://api.deepseek.com/v1/".into(),
            model: "deepseek-chat".into(),
        },
    ];
    let r = LlmRouter::new(
        RouterConfig {
            tasks: vec![(
                Task::Translate,
                TaskRoute {
                    mode: Mode::Cloud,
                    primary: "sysmt".into(),
                    fallback: None,
                },
            )],
            ..RouterConfig::default()
        },
        specs,
        b,
        Arc::new(ManualClock::new(0)),
        Arc::new(RecordingSleeper::default()),
        Arc::new(|| 0.0),
    )
    .unwrap();
    r.set_online(false);
    assert_eq!(
        block_on(r.test_backend("sysmt", &req())).unwrap().text,
        "系统译文"
    );
    assert_eq!(
        block_on(r.test_backend("deepseek", &req()))
            .unwrap_err()
            .kind,
        TrKind::Net
    );
}
