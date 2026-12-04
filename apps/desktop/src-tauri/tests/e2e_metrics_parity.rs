//! 度量口径对拍（N-974）：Rust `loopback_analysis`（100ms 窗、−50 dBFS、缺口 >150ms）与 Python 度量库
//! `tests/e2e/ptt_e2e/metrics.py` 对同一份确定性信号配方（`tests/e2e/fixtures/parity.json`）必须给出一致结果。
//! 改了任一边的口径：`PTT_E2E_REGEN_PARITY=1 pytest tests/e2e/l1/test_parity.py` 重生成 expected，再跑本测试。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ptt_app::loopback_analysis::{analyze, gaps, Span};
use serde_json::Value;

fn build(recipe: &Value) -> (Vec<f32>, u32) {
    let rate = recipe["rate"].as_u64().unwrap() as u32;
    let hz = recipe["hz"].as_f64().unwrap();
    let mut out = Vec::new();
    let mut idx: u64 = 0;
    for seg in recipe["segments"].as_array().unwrap() {
        let dur_ms = seg[0].as_u64().unwrap();
        let amp = seg[1].as_f64().unwrap();
        let n = u64::from(rate) * dur_ms / 1000;
        for i in idx..idx + n {
            let t = i as f64 / f64::from(rate);
            out.push((amp * (2.0 * std::f64::consts::PI * hz * t).sin()) as f32);
        }
        idx += n;
    }
    (out, rate)
}

#[test]
fn rust_analysis_matches_python_metrics_on_the_shared_recipe() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/e2e/fixtures/parity.json"
    );
    let data: Value = serde_json::from_str(
        &std::fs::read_to_string(path).expect("缺 tests/e2e/fixtures/parity.json"),
    )
    .unwrap();
    let (x, rate) = build(&data["recipe"]);
    let a = analyze(&x, rate);
    let exp = &data["expected"];
    assert_eq!(a.duration_ms, exp["duration_ms"].as_u64().unwrap());
    assert_eq!(a.first_active_ms, exp["first_active_ms"].as_u64());
    assert_eq!(a.last_active_ms, exp["last_active_ms"].as_u64());
    assert!((f64::from(a.active_ratio) - exp["active_ratio"].as_f64().unwrap()).abs() < 1e-3);
    let ew = exp["windows_dbfs"].as_array().unwrap();
    assert_eq!(a.windows_dbfs.len(), ew.len());
    for (i, (r, p)) in a.windows_dbfs.iter().zip(ew).enumerate() {
        assert!(
            (f64::from(*r) - p.as_f64().unwrap()).abs() <= 0.15,
            "窗口 {i}: rust {r} vs python {p}"
        );
    }
    let g = gaps(
        &a,
        &[Span {
            start_ms: 0,
            end_ms: a.duration_ms,
        }],
    );
    let got: Vec<[u64; 2]> = g.iter().map(|s| [s.start_ms, s.end_ms]).collect();
    let want: Vec<[u64; 2]> = exp["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| [v[0].as_u64().unwrap(), v[1].as_u64().unwrap()])
        .collect();
    assert_eq!(got, want);
}
