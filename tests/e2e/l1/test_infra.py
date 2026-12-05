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


def _manifest_raw() -> dict:
    import json

    from ptt_e2e import models

    return json.loads(models.MANIFEST.read_text(encoding="utf-8"))


def _ids(items) -> set[str]:  # noqa: ANN001
    return {m.id for m in items}


def _seed_model(m, root: Path) -> None:  # noqa: ANN001
    """在指定模型根下造出该模型的最小可判定形态（文件型写文件，目录型写 marker）。"""
    from ptt_e2e import models

    p = models.install_path(m, root)
    if m.kind == "file":
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(b"x")
        return
    p.mkdir(parents=True, exist_ok=True)
    if m.marker_files:
        for rel in m.marker_files:
            f = p / rel
            f.parent.mkdir(parents=True, exist_ok=True)
            f.write_bytes(b"x")
    else:
        (p / "sentinel").write_bytes(b"x")


def test_manifest_v2_profiles_are_the_model_truth_source():
    """e2e 只从清单 v2 的 `profiles` 取计划，不手抄第二份模型清单。

    两套计划都必须能逐槽解析到清单里的模型；最小包成员是旁听/发言地基，推荐包在其上
    增加 `asr_stream` 与 TTS。
    """
    from ptt_e2e import models

    raw = _manifest_raw()
    assert raw["schema_version"] == 2
    catalog = models.parse_manifest(raw)
    by_id = {m.id: m for m in catalog.models}
    for plan in (models.PROFILE_MINIMAL, models.PROFILE_RECOMMENDED):
        profile = catalog.profile(plan)
        assert profile.slots, f"{plan} 计划不能为空"
        for slot in profile.slots:
            assert slot.model_id in by_id, f"{plan}.{slot.name} 指向不存在的模型 {slot.model_id}"
            assert catalog.profile_slot(plan, slot.name) is by_id[slot.model_id]
    assert _ids(catalog.minimal_models()) == {
        slot.model_id for slot in catalog.profile(models.PROFILE_MINIMAL).slots
    }
    assert _ids(catalog.recommended_models()) == {
        slot.model_id for slot in catalog.profile(models.PROFILE_RECOMMENDED).slots
    }
    assert "asr" in _ids(catalog.minimal_models())
    assert "asr_stream" in _ids(catalog.recommended_models())
    assert "asr_stream" not in _ids(catalog.minimal_models())
    assert "tts_fixed" in _ids(catalog.unplanned_models())


def test_install_name_prefers_artifact_name():
    """安装名取清单 `artifact.name`；过渡清单没有 `artifact` 时才回退 `name`。"""
    from ptt_e2e import models

    raw = _manifest_raw()
    model = next(m for m in raw["models"] if m["id"] == "asr")
    model["name"] = "legacy-name"
    model["artifact"] = {"kind": "directory", "name": "artifact-name"}
    m = models.parse_manifest(raw).by_id("asr")
    assert m.name == "artifact-name"
    assert m.kind == "directory"
    assert models.install_path(m, Path("/models")).name == "artifact-name"


def test_model_classification_ignores_the_delivery_field():
    """e2e 的计划分类不得依赖过渡字段 `delivery`：翻转或删除它都不改变分类。

    这里直接把清单里的值翻反、再整体删除，两次解析结果都必须与原始清单一致——
    证明分类只来自 `profiles`。
    """
    from ptt_e2e import models

    raw = _manifest_raw()
    baseline = models.parse_manifest(raw)
    expected_minimal = _ids(baseline.minimal_models())
    expected_recommended = _ids(baseline.recommended_models())

    flipped = _manifest_raw()
    for m in flipped["models"]:
        m["delivery"] = {"required": "optional", "optional": "required"}.get(m.get("delivery"), "bogus")
    after_flip = models.parse_manifest(flipped)
    assert _ids(after_flip.minimal_models()) == expected_minimal
    assert _ids(after_flip.recommended_models()) == expected_recommended

    removed = _manifest_raw()
    for m in removed["models"]:
        m.pop("delivery", None)
    after_remove = models.parse_manifest(removed)
    assert _ids(after_remove.minimal_models()) == expected_minimal
    assert _ids(after_remove.recommended_models()) == expected_recommended


def test_e2e_python_does_not_read_the_delivery_field():
    """e2e 的 Python 模块里不得出现 `"delivery"` 字面量（计划分类只用 `profiles`）。"""
    import ast

    from ptt_e2e import paths

    self_path = Path(__file__).resolve()
    offenders = []
    for p in sorted(paths.E2E_DIR.rglob("*.py")):
        if p.resolve() == self_path:  # 本测试故意构造/翻转该字段
            continue
        tree = ast.parse(p.read_text(encoding="utf-8"))
        if any(isinstance(n, ast.Constant) and n.value == "delivery" for n in ast.walk(tree)):
            offenders.append(str(p.relative_to(paths.E2E_DIR)))
    assert not offenders, f"e2e 仍在读取已弃用的清单字段 delivery：{offenders}"


def test_minimal_and_recommended_packs_locate_every_slot(tmp_path: Path, monkeypatch):
    """最小包与推荐包两种形态下，每个槽都能在各自模型根定位到模型，且不会误用另一包的内容。"""
    from ptt_e2e import models

    catalog = models.catalog()
    plans = (models.PROFILE_MINIMAL, models.PROFILE_RECOMMENDED)
    roots: dict[str, Path] = {}
    for plan in plans:
        root = tmp_path / plan
        roots[plan] = root
        for m in catalog.profile_models(plan):
            _seed_model(m, root)
        for slot in catalog.profile(plan).slots:
            m = catalog.profile_slot(plan, slot.name)
            assert m.id == slot.model_id
            assert models.is_installed(m, root), f"{plan}.{slot.name} 没定位到模型 {m.name}"
        # e2e 默认根跟随 PTT_MODELS_DIR：换成该包形态的根后仍能定位同一批模型。
        monkeypatch.setenv("PTT_MODELS_DIR", str(root))
        for slot in catalog.profile(plan).slots:
            assert models.is_installed(catalog.profile_slot(plan, slot.name))
        # 另一计划独有的成员不应在本根里被误判为已安装。
        other = plans[1] if plan == plans[0] else plans[0]
        only_other = {m.id for m in catalog.profile_models(other)} - {m.id for m in catalog.profile_models(plan)}
        for model_id in only_other:
            assert not models.is_installed(catalog.by_id(model_id), root)
    m = catalog.by_id("asr")
    assert models.install_path(m, roots[plans[0]]) != models.install_path(m, roots[plans[1]])


def test_missing_asr_blocks_l3_but_recommended_only_member_does_not(tmp_path: Path, monkeypatch):
    """最小包成员（asr）缺失必须阻断 L3；推荐包独有成员缺失只让用例 SKIP。"""
    monkeypatch.setenv("PTT_MODELS_DIR", str(tmp_path))  # 空根 → 所有模型都缺
    checks = {c.id: c for c in env_check.check_assets()}
    asr = checks["asset.model.asr"]
    assert asr.status == env_check.MISSING and asr.owner == "setup"
    asr_stream = checks["asset.model.asr_stream"]
    assert asr_stream.status == env_check.WARN and asr_stream.owner == "info"
    blockers = {c.id for c in env_check.l3_blockers(list(checks.values()))}
    assert "asset.model.asr" in blockers
    assert "asset.model.asr_stream" not in blockers


def test_env_check_titles_classify_by_profile():
    """预检标题把最小包成员、推荐包独有成员与按需候选分开。"""
    checks = {c.id: c for c in env_check.check_assets() if c.id.startswith("asset.model.")}
    assert "最小包" in checks["asset.model.asr"].title
    assert "推荐包" in checks["asset.model.asr_stream"].title
    assert "按需" in checks["asset.model.tts_fixed"].title
