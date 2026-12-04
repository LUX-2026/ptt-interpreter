//! 组合根装配测试·真实基准（V2-8b，G24）：真实 `compose()` + 真实 `Services`（有数据目录）+ 真命令 `capability_report` / `bench_run` /
//! `bench_cancel`；只有“探测”可替身（真模型/真 TTS 引擎要真机）。
//! 往返：`bench_run` 编排 → `state.json benchmark` → `capability_report`（measured、headroom、重跑原因）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::{Arc, Mutex};

use ptt_app::ipc_wizard::{execute_bench, read_hardware, run_bench_command, StepSink};
use ptt_capability::{BenchProbes, BenchRecord, Benchmark, HwFingerprint, Probe, TierRules};
use tauri::Manager;

/// 替身探测：全部给固定好值；`cancel_at` 指定在哪一项返回取消。
struct Fake {
    cancel_at: Option<&'static str>,
}
impl Fake {
    fn pick<T>(&self, name: &'static str, v: T) -> Probe<T> {
        if self.cancel_at == Some(name) {
            Probe::Cancelled
        } else {
            Probe::Value(v)
        }
    }
}
impl BenchProbes for Fake {
    fn asr_rtf(&mut self) -> Probe<f64> {
        self.pick("asr", 0.2)
    }
    fn embed_rtf(&mut self) -> Probe<f64> {
        self.pick("embed", 0.1)
    }
    fn tts_fixed_s(&mut self) -> Probe<f64> {
        self.pick("tts", 0.8)
    }
    fn cpu_pressure(&mut self) -> Probe<f64> {
        self.pick("cpu", 0.5)
    }
    fn headroom_gb(&mut self) -> Option<f64> {
        Some(7.5)
    }
}

fn old_record(
    hw: &ptt_capability::HardwareInfo,
    measured_at_ms: u64,
    mem_delta: u32,
) -> BenchRecord {
    let mut fp = HwFingerprint::of(hw);
    fp.mem_gb += mem_delta;
    BenchRecord {
        measured_at_ms: Some(measured_at_ms),
        hw: fp,
        bench: Benchmark {
            asr_rtf: Some(0.2),
            ..Benchmark::default()
        },
        embed_rtf: None,
        headroom_gb: Some(3.0),
        incomplete: false,
    }
}

#[tokio::test]
async fn e2e_wiring_bench_roundtrips_through_state_json_and_capability_report() {
    let r = rig(Opts {
        bare: true,
        ..Opts::default()
    })
    .await;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());
    let svc = r.root.state.services();
    let dir = svc.data_dir.clone().expect("bare 装配有数据目录");
    let (hw, os_raw) = read_hardware();
    if hw.os < ptt_capability::OsVersion::MIN_SUPPORTED {
        r.shutdown();
        return; // 本机系统太旧：基准按 os_unsupported 走，另有单测
    }
    let rules = TierRules::default();

    // 1) 没测过：measured=false、要求重跑 never，档位来自硬件预计
    let before = ptt_app::ipc_auto::capability_report(app.state())
        .await
        .unwrap();
    assert!(!before.measured);
    assert_eq!(before.rerun_reason.as_deref(), Some("never"));
    assert!(before.headroom_gb.is_none() && before.mem_gb > 0.0);
    assert!(before.reasons.iter().any(|s| s.contains("还没做真实自检")));

    // 2) 跑基准（替身探测，真实 Services/落盘）→ state.json 写入 benchmark+tier
    let rep = execute_bench(
        svc,
        &hw,
        os_raw,
        &rules,
        &mut Fake { cancel_at: None },
        now(),
        &mut |_, _, _| {},
    );
    assert_eq!(rep.outcome, "passed");
    assert!(rep.measured);
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("state.json")).unwrap()).unwrap();
    assert!(v["benchmark"]["asr_rtf"].is_number() && v["tier"].is_string());
    assert_eq!(v["tier"], rep.tier.clone().unwrap());

    // 3) capability_report：measured 由 false→true，带 chip/mem_gb/os/headroom，不再要求重跑
    let after = ptt_app::ipc_auto::capability_report(app.state())
        .await
        .unwrap();
    assert!(after.measured, "{after:?}");
    assert_eq!(after.headroom_gb, Some(7.5));
    assert_eq!(after.rerun_reason, None);
    assert_eq!(after.measured_age_days, Some(0));
    assert!(!after.reasons.iter().any(|s| s.contains("还没做真实自检")));
    assert_eq!(after.chip, before.chip);
    assert_eq!(after.tier, rep.tier, "capability_report 的档位 = 基准判档");

    // 4) “重启”：重新打开服务读回同一条记录
    let again = ptt_app::composition::bench_svc::BenchService::open(Some(dir.join("state.json")));
    assert_eq!(again.cached(), svc.bench.cached());

    // 5) >30 天 → 过期；硬件变了 → 重跑；都不信旧数据（measured=false）
    svc.bench.store(&old_record(&hw, 1, 0), "C");
    let exp = ptt_app::ipc_auto::capability_report(app.state())
        .await
        .unwrap();
    assert!(!exp.measured);
    assert_eq!(exp.rerun_reason.as_deref(), Some("expired"));
    svc.bench.store(
        &old_record(
            &hw,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            8,
        ),
        "C",
    );
    let hwc = ptt_app::ipc_auto::capability_report(app.state())
        .await
        .unwrap();
    assert!(!hwc.measured);
    assert_eq!(hwc.rerun_reason.as_deref(), Some("hardware_changed"));
    r.shutdown();
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// 取消 → 保守 C、`measured=false`、不写缓存、不覆盖旧结果；`capability_report` 只读（不会因读而写文件/起基准）。
#[tokio::test]
async fn e2e_wiring_bench_cancel_is_conservative_and_capability_report_never_writes() {
    let r = rig(Opts {
        bare: true,
        ..Opts::default()
    })
    .await;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());
    let svc = r.root.state.services();
    let dir = svc.data_dir.clone().unwrap();
    let (hw, os_raw) = read_hardware();
    if hw.os < ptt_capability::OsVersion::MIN_SUPPORTED {
        r.shutdown();
        return;
    }
    // 只读命令：多次调用后 state.json 不出现 benchmark
    for _ in 0..3 {
        ptt_app::ipc_auto::capability_report(app.state())
            .await
            .unwrap();
    }
    let has_bench = |dir: &std::path::Path| {
        std::fs::read_to_string(dir.join("state.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .is_some_and(|v| v.get("benchmark").is_some())
    };
    assert!(!has_bench(&dir), "capability_report 不得写基准");

    let rep = execute_bench(
        svc,
        &hw,
        os_raw,
        &TierRules::default(),
        &mut Fake {
            cancel_at: Some("tts"),
        },
        now(),
        &mut |_, _, _| {},
    );
    assert_eq!(rep.outcome, "cancelled");
    assert_eq!((rep.tier.as_deref(), rep.measured), (Some("C"), false));
    assert!(!has_bench(&dir), "被取消不写缓存");

    // 空闲时 bench_cancel 是无害空操作
    ptt_app::ipc_wizard::bench_cancel(app.state())
        .await
        .unwrap();
    assert!(
        svc.bench.try_begin().is_ok(),
        "取消标志不残留，下一次基准可正常开始"
    );
    r.shutdown();
}

/// 真命令 `bench_run`（真实 `AppProbes`、无模型的装配）：不崩、不挂；没有任何可测项时按“预计档位、未实测”回答（旧向导第一步不被打断）。
#[tokio::test]
async fn e2e_wiring_bench_run_command_is_safe_without_models_and_old_wizard_shape_holds() {
    let r = rig(Opts {
        bare: true,
        ..Opts::default()
    })
    .await;
    let app = tauri::test::mock_app();
    app.manage(r.root.state.clone());
    let steps: Arc<Mutex<Vec<(String, u32, u32)>>> = Arc::default();
    let sink_steps = Arc::clone(&steps);
    let sink: StepSink = Arc::new(move |s, i, t| sink_steps.lock().unwrap().push((s.into(), i, t)));
    let rep = run_bench_command(r.root.state.clone(), Arc::clone(&sink))
        .await
        .unwrap();
    // bench_step：序号递增、total 恒定、step 名在枚举内（节流后可能少于总数，但至少有第一步）
    {
        let got = steps.lock().unwrap();
        assert!(!got.is_empty() || rep.outcome != "passed", "{rep:?}");
        assert!(got.windows(2).all(|w| w[0].1 < w[1].1 && w[0].2 == w[1].2));
        assert!(got.iter().all(
            |(s, i, t)| ["asr", "embed", "tts", "cpu"].contains(&s.as_str()) && *i >= 1 && i <= t
        ));
    }
    // 旧向导只读 outcome/tier：值域不变（passed/os_unsupported/...；passed 时 tier 为 A/B/C）
    assert!(
        ["passed", "os_unsupported", "failed"].contains(&rep.outcome.as_str()),
        "{rep:?}"
    );
    if rep.outcome == "passed" {
        assert!(matches!(rep.tier.as_deref(), Some("A" | "B" | "C")));
    }
    r.shutdown();
}

/// `bench_step` 节流：相邻两条至少隔 500ms（≤2Hz），第一条总发。
#[test]
fn bench_step_throttle_is_at_most_2hz() {
    use ptt_app::ipc_wizard::StepThrottle;
    use std::time::{Duration, Instant};
    let mut t = StepThrottle::new(Duration::from_millis(500));
    let t0 = Instant::now();
    assert!(t.allow(t0));
    assert!(!t.allow(t0 + Duration::from_millis(100)));
    assert!(!t.allow(t0 + Duration::from_millis(499)));
    assert!(t.allow(t0 + Duration::from_millis(500)));
    assert!(!t.allow(t0 + Duration::from_millis(900)));
}
