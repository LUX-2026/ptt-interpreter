"""L1：基线标定汇总（纯 Python）：多轮 report.json → 各指标 n/中位数/P95/最大值。"""

from __future__ import annotations

import json
from pathlib import Path

from ptt_e2e import calibration


def _round(root: Path, name: str, cases: list[dict]) -> None:
    d = root / name
    d.mkdir(parents=True)
    (d / "report.json").write_text(json.dumps({
        "git_sha": "S", "summary": {"pass": 1, "fail": 0, "skip": 0, "recorded": 0, "error": 0}, "cases": cases,
    }))


def _case(cid: str, verdicts: list[tuple[str, float]], values: dict | None = None, status: str = "PASS") -> dict:
    return {"id": cid, "level": "l3", "status": status,
            "verdicts": [{"name": n, "value": v} for n, v in verdicts], "values": values or {}}


def test_collect_computes_stats_and_skips_non_numeric(tmp_path: Path):
    _round(tmp_path, "round-01", [_case("R2", [("r2.extra_gaps", 0), ("r2.extra_silence_pp", -0.5)], {"duration_ratio": 0.05})])
    _round(tmp_path, "round-02", [_case("R2", [("r2.extra_gaps", 1), ("r2.extra_silence_pp", 1.5)], {"duration_ratio": 0.1})])
    _round(tmp_path, "round-03", [_case("M1-a", [("m1.subtitle_char_error", 0.0), ("m1.subtitle_char_error", 0.2)],
                                       {"stub_matched": ["exact", "default"], "ok": True, "translated": "x"})])
    data = calibration.collect(tmp_path)
    assert len(data["rounds"]) == 3 and all(r["complete"] for r in data["rounds"])
    gaps = data["verdicts"]["r2.extra_gaps"]
    assert gaps["n"] == 2 and gaps["median"] == 0.5 and gaps["max"] == 1
    assert data["verdicts"]["m1.subtitle_char_error"]["n"] == 2 and data["verdicts"]["m1.subtitle_char_error"]["p95"] == 0.2
    # 数值型 values 展开；字符串/布尔不进统计
    assert data["values"]["R2.duration_ratio"]["max"] == 0.1
    assert "M1-a.stub_matched" not in data["values"] and "M1-a.ok" not in data["values"]


def test_collect_records_failures_and_incomplete_rounds(tmp_path: Path):
    _round(tmp_path, "round-01", [_case("R2", [("r2.extra_gaps", 9)], status="FAIL")])
    (tmp_path / "round-02").mkdir()  # 没有 report.json（上次中断）
    data = calibration.collect(tmp_path)
    assert data["rounds"][1] == {"round": "round-02", "complete": False, "git_sha": None, "summary": {}, "cases": 0, "failed": []}
    assert data["failures"] and data["failures"][0]["case"] == "R2"
    md = calibration.to_markdown(data)
    assert "完成 1 / 2" in md and "R2" in md


def test_only_numeric_round_dirs_count(tmp_path: Path):
    _round(tmp_path, "round-01", [_case("R2", [("r2.extra_gaps", 0)])])
    _round(tmp_path, "round-01.invalid-hookpath", [_case("R2", [("r2.extra_gaps", 9)])])
    data = calibration.collect(tmp_path)
    assert [r["round"] for r in data["rounds"]] == ["round-01"]
    assert data["verdicts"]["r2.extra_gaps"]["n"] == 1


def test_collect_excludes_failed_cases_from_stats(tmp_path: Path):
    """E-16：FAIL/ERROR 用例的数值不代表正常行为，不得进基线统计（只在 failures 里列出）。"""
    _round(tmp_path, "round-01", [
        _case("R2", [("r2.extra_gaps", 9)], {"duration_ratio": 0.5}, status="FAIL"),
        _case("M1-a", [("m1.subtitle_char_error", 0.1)], {"ok": False, "lat": 12.0}),
    ])
    data = calibration.collect(tmp_path)
    assert "r2.extra_gaps" not in data["verdicts"]
    assert "R2.duration_ratio" not in data["values"]
    assert data["verdicts"]["m1.subtitle_char_error"]["n"] == 1
    assert data["values"]["M1-a.lat"]["n"] == 1
    assert data["failures"][0]["case"] == "R2"


def test_collect_validates_round_count_and_single_sha(tmp_path: Path):
    """E-16：标定要求 ≥20 轮且同一 git sha；不满足要在汇总里明确标出，不能默默出阈值。"""
    for i in range(3):
        _round(tmp_path, f"round-{i + 1:02d}", [_case("R2", [("r2.extra_gaps", i)])])
    data = calibration.collect(tmp_path)
    cal = data["calibration"]
    assert cal["rounds_required"] == 20
    assert cal["rounds_complete"] == 3 and cal["valid"] is False
    assert cal["git_shas"] == ["S"]
    # sha 不一致同样无效
    d = tmp_path / "round-04"
    d.mkdir()
    (d / "report.json").write_text(json.dumps({
        "git_sha": "T", "summary": {}, "cases": [_case("R2", [("r2.extra_gaps", 0)])],
    }))
    cal = calibration.collect(tmp_path)["calibration"]
    assert cal["git_shas"] == ["S", "T"] and cal["valid"] is False
    md = calibration.to_markdown(calibration.collect(tmp_path))
    assert "标定无效" in md


def test_calibration_invalid_when_a_round_has_failures(tmp_path: Path):
    """A-07：有失败轮的标定不能被当作有效基线（E-16 只用 statistics 排除了失败用例的数值）。"""
    for i in range(1, 21):
        status = "FAIL" if i == 5 else "PASS"
        _round(tmp_path, f"round-{i:02d}", [_case("R2", [("r2.extra_gaps", 0)], status=status)])
    cal = calibration.collect(tmp_path)["calibration"]
    assert cal["rounds_complete"] == 20
    assert cal["valid"] is False
    assert cal["failed_rounds"] == ["round-05"]
    assert "失败" in cal["reason"] and "round-05" in cal["reason"]


def test_check_summary_reports_invalid_calibration(tmp_path: Path):
    """A-07：~scripts/e2e-baseline.sh 靠它决定退出码——有效=0，无效/读不出=非零且给出原因。"""
    p = tmp_path / "summary.json"
    p.write_text(json.dumps({"calibration": {"valid": False, "reason": "完成 3 轮 < 20 轮"}}))
    ok, why = calibration.check_summary(p)
    assert not ok and "完成 3 轮" in why
    p.write_text(json.dumps({"calibration": {"valid": True, "reason": ""}}))
    assert calibration.check_summary(p)[0] is True
    p.write_text("{}")
    assert calibration.check_summary(p)[0] is False
    p.write_text("{ 坏")
    assert calibration.check_summary(p)[0] is False


def test_percentile_is_nearest_rank():
    xs = [float(i) for i in range(1, 21)]
    assert calibration.percentile(xs, 0.5) == 10
    assert calibration.percentile(xs, 0.95) == 19
    assert calibration.percentile([3.0], 0.95) == 3.0
