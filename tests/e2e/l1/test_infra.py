"""L1：阈值判定、事件日志、报告生成、环境预检的单测（纯 Python，无设备、无授权）。"""

from __future__ import annotations

import datetime as dt
import json
from pathlib import Path

import pytest

from ptt_e2e import env_check, report
from ptt_e2e.events import EventLog, payload
from ptt_e2e.thresholds import FAIL, PASS, RECORDED, Thresholds


def test_thresholds_record_only_before_deadline_then_enforce():
    early = Thresholds.load(today=dt.date(2026, 11, 6))
    late = Thresholds.load(today=dt.date(2026, 12, 1))
    assert early.record_only and not late.record_only
    n = "m3a.first_audio_latency_ms"
    assert early.judge(n, 99_999).status == RECORDED
    assert late.judge(n, 99_999).status == FAIL
    assert late.judge(n, 100).status == PASS


def _first_pending(data: dict) -> tuple[str, dict]:
    """从真实 thresholds 里挑第一个带 `pending` 的项（pending 会随修复转移，不能写死某项）。"""
    for group, items in data.items():
        if group == "policy":
            continue
        for key, cfg in items.items():
            if str(cfg.get("pending", "")).strip():
                return f"{group}.{key}", cfg
    return "", {}


def test_thresholds_pending_entry_stays_recorded_after_deadline():
    import tomllib

    from ptt_e2e.paths import THRESHOLDS

    data = tomllib.loads(THRESHOLDS.read_text())
    name, cfg = _first_pending(data)
    if not name:
        # pending 全部修完时不能因此变红：用一条合成的 pending 项继续验证语义本身（E-07 格式：必带 expires/tracking）。
        data = {"policy": {"record_only_until": "2026-01-01"},
                "x": {"pending_sample": {"value": 1.0, "op": "<=", "basis": "b", "pending": "合成样本",
                                         "expires": "2027-06-01", "tracking": "N-1234"}}}
        name, cfg = "x.pending_sample", data["x"]["pending_sample"]
    # 取一个“若按阈值判定必然失败”的值，证明 pending 生效时它仍只记录。
    bad = float(cfg["value"]) + 1 if cfg["op"] == "<=" else float(cfg["value"]) - 1
    t = Thresholds(data, today=dt.date(2026, 12, 1))
    v = t.judge(name, bad)
    assert v.status == RECORDED and v.pending, "待查项过了标定期也只记录，且必须标出原因"
    assert v.as_dict()["pending"] == v.pending


def test_m4b_char_error_threshold_is_enforced_and_rejects_unrelated_text():
    """E-04 门禁自测：M4-b 的 CER 项已转强制（无 `pending`），判据仍可证伪。

    好样本（20 轮基线的最大值 0.433962）必绿、坏样本（完全无关的文本）必红——只改配置把 `pending`/标定期
    加回去，或把阈值放宽到 1.0，这两条断言都会红。
    """
    import tomllib

    from ptt_e2e import metrics
    from ptt_e2e.paths import THRESHOLDS

    cfg = tomllib.loads(THRESHOLDS.read_text())["m4b"]["recorded_char_error"]
    assert not str(cfg.get("pending", "")).strip(), "M4-b CER 已按 20 轮基线定阈值，不得再标 pending"
    t = Thresholds.load()
    ref = "We should confirm the progress again next Wednesday afternoon"
    assert t.judge("m4b.recorded_char_error", 0.433962, record_only=False).status == PASS
    assert t.judge("m4b.recorded_char_error", metrics.cer(ref, "Thank you. The meeting will start soon."),
                   record_only=False).status == FAIL


def test_m4b_char_error_threshold_sits_on_a_discrete_point_with_real_margin():
    """R-01：CER 分母固定 53 字符，取值是离散的 23/53=0.43396、24/53=0.45283…

    旧阈值 0.45 只比 23/53 高 0.016，再多 1 个字符错误（24/53）就红——20 轮基线的编辑距离分布
    `[9,9,15,15,15,17,17,17,18,18,18,18,23×8]` 里有 8 轮正好落在 23/53，等于余量被离散点吃光。
    新阈值 0.50 让 26/53=0.49057 通过、27/53=0.50943 才红（比基线最大值多容忍 3 个字符错误）。
    这里直接构造这两个离散点验证判据（不依赖 ASR，也不依赖某一次录回）。
    """
    import tomllib

    from ptt_e2e.paths import THRESHOLDS

    t = Thresholds.load()
    assert t.judge("m4b.recorded_char_error", 26 / 53, record_only=False).status == PASS, \
        "26/53=0.49057 必须通过：阈值要有真实余量，不能卡在 0.45 的离散边界"
    assert t.judge("m4b.recorded_char_error", 27 / 53, record_only=False).status == FAIL, \
        "27/53=0.50943 必须红：放宽是有限的，不能一路放到测不出问题"
    # 对照旧阈值 0.45 的“无余量”：23/53 擦边通过，再多 1 个字符错误（24/53）立即失败。
    data = tomllib.loads(THRESHOLDS.read_text())
    data["m4b"]["recorded_char_error"]["value"] = 0.45
    old = Thresholds(data)
    assert old.judge("m4b.recorded_char_error", 23 / 53, record_only=False).status == PASS
    assert old.judge("m4b.recorded_char_error", 24 / 53, record_only=False).status == FAIL


def test_m4b_silence_ratio_threshold_is_mandatory_and_matches_shared_constant():
    """R-02 / R-04：M4-b 的句内静音占比必须强制判定，且与 `ptt_e2e.config` 的共享常量一致。

    好样本取 20 轮基线的最大值 0.0455（必绿），坏样本取“中间挖 400 ms 静音”的 0.20（必红）。
    若有人把该项标回 pending、放宽到 1.0，或只改 L1/L3 其中一边的常量，这条会红。
    """
    import tomllib

    from ptt_e2e.config import M4B_MAX_RECORDED_SILENCE_RATIO
    from ptt_e2e.paths import THRESHOLDS

    cfg = tomllib.loads(THRESHOLDS.read_text())["m4b"]["recorded_silence_ratio"]
    assert not str(cfg.get("pending", "")).strip(), "句内静音占比是强制项，不得标 pending"
    assert cfg["op"] == "<="
    assert float(cfg["value"]) == pytest.approx(M4B_MAX_RECORDED_SILENCE_RATIO), \
        "thresholds.toml 与 ptt_e2e.config 的静音占比常量不一致（两边可一起改错，等于没有共享常量）"
    t = Thresholds.load()
    assert t.judge("m4b.recorded_silence_ratio", 0.0455, record_only=False).status == PASS, \
        "20 轮基线最大值 0.0455 必须通过（正常 TTS 句内停顿不是截断）"
    assert t.judge("m4b.recorded_silence_ratio", 0.20, record_only=False).status == FAIL, \
        "中间挖掉 400 ms 静音的录回必须红（voiced_span 量不出这种截断）"


def test_m3a_recorded_text_error_threshold_matches_its_basis_method():
    """M3-a 录回转写 CER 阈值必须按 basis 的方法落地：基线最大值 0.2 + 方案 §2 绝对余量 0.25 = 0.45。

    2026-11-25 实测 M3-a 同轮其他用例 CER=0 时本项出现过 0.3——旧 value 0.25 低于它自己 basis
    写的方法结论（0.2+0.25），等于阈值没有真实余量，正常的短句 ASR 抖动就会误红。
    这里固定：0.3 必绿、0.46 必红；把 value 改回 0.25（无余量）或放宽到 ≥0.46（失去区分力）都会红。
    """
    import tomllib

    from ptt_e2e.paths import THRESHOLDS

    cfg = tomllib.loads(THRESHOLDS.read_text())["m3a"]["recorded_text_error"]
    assert not str(cfg.get("pending", "")).strip(), "M3-a 录回 CER 已按基线定阈值，不得标 pending"
    assert cfg["op"] == "<="
    # 阈值 = 基线最大值（0.2）+ 绝对余量（0.25）；无余量的值（如 0.25）与本项 basis 的方法不符。
    assert float(cfg["value"]) == pytest.approx(0.45), (
        "m3a.recorded_text_error 应为 0.45（20 轮基线最大值 0.2 + 方案 §2 绝对余量 0.25）；"
        "0.25 低于 basis 自身的方法结论，实测 CER 0.3 时会误红"
    )
    t = Thresholds.load()
    assert t.judge("m3a.recorded_text_error", 0.3, record_only=False).status == PASS, \
        "实测 CER 0.3 必须通过：旧阈值 0.25 会把它误判为回归"
    assert t.judge("m3a.recorded_text_error", 0.46, record_only=False).status == FAIL, \
        "CER 0.46 必须红：余量是有限的，不能一路放宽到失去区分力"


def test_global_record_only_switch_is_off_today():
    """R-03：全局标定期必须已过。

    `record_only_until` 被改到未来时，L3 所有判定项都会静默变成 RECORDED（等于整体停判），
    报告仍然退出码 0——只改一行配置就能让门禁失效。L1 必须能拦住这种“配置变绿”。
    """
    t = Thresholds.load()
    assert not t.record_only, (
        f"policy.record_only_until={t.record_only_until.isoformat()} 还在未来：等于整体停判，"
        "L3 所有判定会静默变成 RECORDED（改一行配置就能变绿）；请把日期改到今天或更早"
    )


def test_soft_verdicts_do_not_decide_case_status():
    """性能快照等 `record_only=True` 的项只进报告，不应把强制期的用例永远压成 RECORDED。"""
    t = Thresholds.load(today=dt.date(2026, 12, 1))
    c = report.CaseResult("Perf", "l3")
    c.add(t.judge("m3a.first_audio_latency_ms", 0))
    c.add(t.judge("perf.cpu_pct_avg", 999, record_only=True))
    c.finalize()
    assert c.status == "PASS"
    assert c.verdicts[1].status == RECORDED and c.verdicts[1].soft
    assert c.as_dict()["verdicts"][1]["soft"] is True


def test_thresholds_missing_key_is_an_error_not_a_pass():
    with pytest.raises(KeyError):
        Thresholds.load().judge("r2.no_such_metric", 0)


def test_thresholds_invalid_op_is_an_error_not_silently_reversed():
    """E-21：op 只允许 `<=`/`>=`；笔误（如 `<`）不得被静默当成 `>=`。"""
    data = {"policy": {"record_only_until": "2026-01-01"},
            "x": {"y": {"value": 1.0, "op": "<", "basis": "b"}}}
    t = Thresholds(data, today=dt.date(2026, 12, 1))
    with pytest.raises(ValueError, match="op"):
        t.judge("x.y", 0.5)


def test_thresholds_file_has_basis_for_every_entry():
    import tomllib
    from ptt_e2e.paths import THRESHOLDS
    d = tomllib.loads(THRESHOLDS.read_text())
    for g, items in d.items():
        if g == "policy":
            continue
        for k, v in items.items():
            assert v.get("basis"), f"{g}.{k} 缺 basis（阈值必须有依据注释）"
            assert v["op"] in ("<=", ">="), f"{g}.{k} op 非法"


def test_event_log_reads_complete_lines_and_waits(tmp_path: Path):
    p = tmp_path / "e.ndjson"
    log = EventLog(p)
    assert log.events == []
    with open(p, "a") as f:
        f.write(json.dumps({"t_ms": 1, "event": "mic_ready", "data": {"data": {"ready": True}}}) + "\n")
        f.write('{"t_ms": 2, "event": "half')  # 半行：不得被解析
    assert [e["event"] for e in log.events] == ["mic_ready"]
    with open(p, "a") as f:
        f.write('way", "data": {}}\n')
    assert log.count("halfway") == 1
    e = log.wait_for("mic_ready", lambda e: payload(e)["ready"], timeout=1)
    assert e["t_ms"] == 1
    with pytest.raises(TimeoutError):
        log.wait_for("never", timeout=0.1)


def test_report_status_rules_and_files(tmp_path: Path):
    t = Thresholds.load(today=dt.date(2026, 12, 1))
    a = report.CaseResult("A", "l3")
    a.add(t.judge("m3a.first_audio_latency_ms", 0))
    b = report.CaseResult("B", "l3")
    b.add(t.judge("m3a.first_audio_latency_ms", 99_999))
    c = report.CaseResult("C", "l3", status=report.SKIP, skip_reasons=["缺 BlackHole"])
    d = report.CaseResult("D", "l3")
    d.add(Thresholds.load(today=dt.date(2026, 11, 6)).judge("m3a.first_audio_latency_ms", 99_999))
    for x in (a, b, c, d):
        x.finalize()
    assert [x.status for x in (a, b, c, d)] == ["PASS", "FAIL", "SKIP", "RECORDED"]
    rep = report.build([a, b, c, d], level="l3", started_at=0)
    assert rep["summary"] == {"pass": 1, "fail": 1, "skip": 1, "recorded": 1, "error": 0}
    assert report.exit_code(rep) == 1
    only_skip = report.build([c], level="l3", started_at=0)
    assert report.exit_code(only_skip) == 0  # 缺条件不是缺陷，但也不是通过（报告里明确 SKIP）
    j, m = report.write(rep, tmp_path / "run")
    assert json.loads(j.read_text())["schema"] == report.SCHEMA
    md = m.read_text()
    assert "未验证" in md and "缺 BlackHole" in md and "同模型自证" in md


def test_env_check_output_is_structured_and_lists_user_actions():
    checks = env_check.run_all()
    ids = {c.id for c in checks}
    assert {"dev.blackhole2", "perm.host.mic", "app.bundle", "asset.golden", "sign.identity"} <= ids
    assert all(c.status in (env_check.OK, env_check.MISSING, env_check.WARN, env_check.UNKNOWN) for c in checks)
    assert all(c.owner in ("setup", "user", "info") for c in checks)
    txt = env_check.render_text(checks)
    assert "e2e 环境预检" in txt
    # 每个“用户项”都必须带可照做的 action
    assert all(c.action for c in env_check.user_actions(checks))
    # l3_blockers 只会返回 L3 必需项
    assert all(not c.id.startswith("perm.host.ax") for c in env_check.l3_blockers(checks))


def test_app_sysaudio_permission_is_unknown_not_ok():
    """E-15：无法静默查询的授权必须标 UNKNOWN，不能写死 OK。"""
    checks = env_check.run_all()
    c = next(x for x in checks if x.id == "perm.app.sysaudio")
    assert c.status == env_check.UNKNOWN
    assert "未知" in env_check.render_text([c])


def test_unknown_check_is_listed_but_does_not_make_doctor_red():
    """UNKNOWN 只是“无法静默确认”，不能让 doctor 一直退 2（绿/红判定混乱），但仍要列出该做的事。"""
    checks = [env_check.Check("perm.app.sysaudio", "系统音频授权", env_check.UNKNOWN, "", "user", "去系统设置授权")]
    assert env_check.user_actions(checks) == checks  # 仍要提示用户
    assert env_check.doctor_exit_code(checks) == 0   # 但不阻塞
    setup_missing = [env_check.Check("py.numpy", "numpy", env_check.MISSING, "", "setup", "bash scripts/e2e-setup.sh")]
    assert env_check.doctor_exit_code(setup_missing) == 2


def test_recording_xruns_are_counted_in_report_and_fail_the_case():
    """E-14：录音回调报告的丢帧/溢出不能静默丢弃（录回会被裁短）；计数写进报告，非零即 FAIL。"""
    import numpy as np

    from ptt_e2e.audio_io import Recording, check_xruns

    ok = Recording(np.zeros(10, np.float32), 48_000, 0.0)
    c = report.CaseResult("ok", "l3")
    check_xruns(c, ok)
    assert c.values["rec_xruns"] == {}

    bad = Recording(np.zeros(10, np.float32), 48_000, 0.0, xruns={"input_overflow": 2}, priming=1)
    c2 = report.CaseResult("bad", "l3")
    with pytest.raises(AssertionError, match="xrun"):
        check_xruns(c2, bad)
    assert c2.values["rec_xruns"] == {"input_overflow": 2}
    assert c2.values["rec_priming"] == 1  # 预热单独记，不算 xrun


def test_model_required_optional_classification_comes_from_manifest():
    """T1：必需/可选只由 spec/models-manifest.json 的 delivery 决定，e2e 不手抄第二份清单。

    这里不复制一份“哪些是必需”的清单（那正是 T1 要消灭的漂移源），只验证：
    分类集合与原始 JSON 的 delivery 字段一一对应，且两类都不为空、安装名取自清单 name。
    """
    import json

    from ptt_e2e import models, paths

    raw = json.loads((paths.REPO / "spec" / "models-manifest.json").read_text())
    by_delivery = {"required": set(), "optional": set()}
    for m in raw["models"]:
        if m["id"] == "driver":
            continue
        by_delivery[str(m.get("delivery", "optional"))].add(m["id"])
    assert {m.id for m in models.required()} == by_delivery["required"]
    assert {m.id for m in models.optional()} == by_delivery["optional"]
    assert models.required() and models.optional()
    for m in models.all_models():
        assert models.install_path(m).name == m.name


def test_l3_blockers_ignore_optional_models_but_block_required():
    """T1：可选模型缺失只让依赖它的用例 SKIP，不能阻塞整层 L3；必需模型缺失才是硬阻塞。"""
    from ptt_e2e import models

    opt, req = models.optional()[0], models.required()[0]
    checks = [env_check.Check(f"asset.model.{opt.id}", "可选", env_check.MISSING, "", "info"),
              env_check.Check(f"asset.model.{req.id}", "必需", env_check.MISSING, "", "setup")]
    blockers = {c.id for c in env_check.l3_blockers(checks)}
    assert f"asset.model.{req.id}" in blockers
    assert f"asset.model.{opt.id}" not in blockers
