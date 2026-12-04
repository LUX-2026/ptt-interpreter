"""pytest 接线：用例结果收集 → report.json/md；L3 缺条件时 SKIP 并列缺项；公共 fixture。

用例写法（见 README「如何加一个新场景」）：用 `case` fixture 记录数值与判定，其余交给本文件：
    def test_xxx(case, thresholds, l3_env, ...):
        case.add(thresholds.judge("r2.extra_gaps", value))
"""

from __future__ import annotations

import json
import sys
import time
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent))

from ptt_e2e import env_check, paths, report, watchdog  # noqa: E402
from ptt_e2e import app_driver  # noqa: E402
from ptt_e2e.app_driver import terminate_live_apps  # noqa: E402
from ptt_e2e.audio_io import device_set_diff, device_signature  # noqa: E402
from ptt_e2e.thresholds import Thresholds  # noqa: E402

_CASES: list[report.CaseResult] = []
_STARTED = time.time()


def pytest_addoption(parser):  # noqa: ANN001
    g = parser.getgroup("ptt-e2e")
    g.addoption("--real-input", action="store_true", help="启用 @real_input 用例（CGEvent 真实键鼠，需辅助功能授权）")
    g.addoption("--e2e-run-dir", default=None, help="报告与留证目录（缺省 .cache/e2e/<时间戳>/；scripts/e2e.sh 会指定）")
    g.addoption("--e2e-level", default=None, help="写进报告的层级标签（l1|l2|l3|all）")
    g.addoption("--e2e-scenario", default=None, help="只跑指定场景编号（如 M3-a、R2；逗号分隔）")


def pytest_configure(config):  # noqa: ANN001
    config.addinivalue_line("markers", "scenario(id): 场景编号（M3-a、R2…），scripts/e2e.sh --scenario 按它筛选")
    config.addinivalue_line(
        "markers",
        f"case_timeout(seconds): 单用例超时覆盖（默认 {watchdog.DEFAULT_CASE_TIMEOUT_S:g}s，"
        f"环境变量 {watchdog.TIMEOUT_ENV} 可覆盖；仅对 l3 用例生效）",
    )


def pytest_collection_modifyitems(config, items):  # noqa: ANN001
    want = config.getoption("--e2e-scenario")
    if want:
        ids = {s.strip() for s in want.split(",")}

        def hit(cid: str) -> bool:
            # 精确匹配；`--scenario M4` 也命中 M4-a/M4-b（编号族），`--scenario M5` 同理。
            return any(cid == i or cid.startswith(i + "-") for i in ids)

        keep, drop = [], []
        for it in items:
            m = it.get_closest_marker("scenario")
            (keep if (m and hit(m.args[0])) else drop).append(it)
        items[:] = keep
        config.hook.pytest_deselected(items=drop)


@pytest.fixture(scope="session")
def run_dir(request) -> Path:  # noqa: ANN001
    opt = request.config.getoption("--e2e-run-dir")
    if opt:
        d = Path(opt)
        d.mkdir(parents=True, exist_ok=True)
        return d
    return paths.new_run_dir()


@pytest.fixture(scope="session")
def thresholds() -> Thresholds:
    return Thresholds.load()


@pytest.fixture(autouse=True)
def case(request, run_dir) -> report.CaseResult:  # noqa: ANN001
    level = report.level_for_nodeid(request.node.nodeid)
    sc = request.node.get_closest_marker("scenario")
    c = report.CaseResult(id=(sc.args[0] if sc else request.node.name), level=level)
    c.evidence_dir = run_dir / request.node.name  # type: ignore[attr-defined]
    request.node._ptt_case = c
    c._t0 = time.time()  # type: ignore[attr-defined]
    _CASES.append(c)
    # E-12：`real_input` 用例在**运行期** skip（不在收集期 deselect），这样它们仍出现在报告里（SKIP = 未验证）。
    if "real_input" in request.node.keywords and not request.config.getoption("--real-input"):
        reason = "需要 --real-input（辅助功能授权后用 CGEvent 真实键鼠）；未验证"
        c.status = report.SKIP
        c.skip_reasons = [reason]
        pytest.skip(reason)
    return c


def _is_l3(item) -> bool:  # noqa: ANN001
    return item.get_closest_marker("l3") is not None


@pytest.fixture(autouse=True)
def l3_case_watchdog(request, case):  # noqa: ANN001
    """N-1138：给每个 L3 用例设墙钟上限（默认 180s；`PTT_E2E_CASE_TIMEOUT_S` 或 `case_timeout` 标记覆盖）。

    超时抛 `CaseTimeout`（不是 AssertionError → 报告记 ERROR“环境/挂起”），消息含秒数、用例名、
    插拔/设备占用提示与留证目录；抛之前先 `terminate_live_apps()` 收掉该用例启动的被测 app，
    避免挂起的进程污染后续用例。L1/L2 不装（纯 Python/无设备）。
    """
    if not _is_l3(request.node):
        yield
        return
    marker = request.node.get_closest_marker("case_timeout")
    secs = watchdog.case_timeout_seconds(marker.args if marker else None)
    with watchdog.case_timeout(
        secs,
        name=request.node.name,
        evidence_dir=getattr(case, "evidence_dir", None),
        on_timeout=terminate_live_apps,
    ):
        yield


@pytest.fixture(scope="session")
def _l3_device_baseline() -> list[tuple[str, str]] | None:
    """L3 开跑前记录一次音频设备集合（名称+方向）。惰性创建：只有 L3 用例取用，L1 不碰设备。"""
    return device_signature()


@pytest.fixture(autouse=True)
def l3_device_stability(request, case):  # noqa: ANN001
    """N-1138：每条 L3 用例开始前比对设备集合；运行中插拔/切换输出 → 该用例判环境错误（ERROR）。

    集合不变时行为与原来完全一致；设备枚举不可用（None）时跳过，把缺设备/缺依赖留给 `l3_env` 的 SKIP。
    """
    if not _is_l3(request.node):
        return
    baseline = request.getfixturevalue("_l3_device_baseline")
    current = device_signature()
    if baseline is None or current is None or current == baseline:
        return
    added, removed = device_set_diff(baseline, current)
    evidence_dir = getattr(case, "evidence_dir", None)
    rel = None
    if evidence_dir is not None:
        evidence_dir.mkdir(parents=True, exist_ok=True)
        (evidence_dir / "device-change.json").write_text(
            json.dumps({"baseline": baseline, "current": current, "added": added, "removed": removed},
                       ensure_ascii=False, indent=1))
        rel = f"{request.node.name}/device-change.json"
        case.evidence["device_change"] = rel
    msg = ("环境错误：音频设备集合在运行中变化（插拔/切换输出），本用例结论不可信。"
           f"新增={added}；移除={removed}；留证={rel}")
    case.notes.append(msg)
    pytest.fail(msg, pytrace=False)


@pytest.fixture(scope="session")
def env_checks() -> list[env_check.Check]:
    return env_check.run_all()


@pytest.fixture
def l3_env(case, env_checks):  # noqa: ANN001
    """L3 前置：缺任何一项就 SKIP（= 未验证，不算失败），并把缺项与“用户只需点这几项”写进报告。"""
    blockers = env_check.l3_blockers(env_checks)
    if blockers:
        case.skip_reasons = [f"{b.title}：{b.detail}" + (f"（{b.action}）" if b.action else "") for b in blockers]
        pytest.skip("L3 缺条件（需授权/设备/构建后验证）：" + "；".join(b.title for b in blockers))
    return env_checks


def _record_engines(c: report.CaseResult) -> None:
    """N-1156：把本场景实际解析出的出声引擎写进报告（`tts.engine.<语言>`，缺省也显式写）。

    来源是 app 侧的 `stage=tts_engine` 日志（`PTT_E2E=1` 时每次合成前一条），只含语言码与引擎 token，
    没有识别/翻译文本。同一用例可能创建/重启多个 driver，按创建时间聚合；没有 TTS 的场景写“未触发”，
    不编造引擎。
    """
    if c.level not in ("l3", "l4"):
        return
    engines = app_driver.engines_since(getattr(c, "_t0", 0.0))
    if engines:
        for lang in sorted(engines):
            c.values[f"tts.engine.{lang}"] = engines[lang]
    else:
        c.values.setdefault("tts.engine", "—（本场景未触发 TTS）")


@pytest.hookimpl(hookwrapper=True)
def pytest_runtest_makereport(item, call):  # noqa: ANN001
    out = yield
    rep = out.get_result()
    c: report.CaseResult | None = getattr(item, "_ptt_case", None)
    if c is None:
        return
    if rep.when == "call" or (rep.when == "setup" and rep.skipped):
        _record_engines(c)
        c.duration_s = time.time() - getattr(c, "_t0", time.time())
        if rep.skipped:
            c.status = report.SKIP
            if not c.skip_reasons:
                c.skip_reasons = [str(rep.longrepr[2]) if isinstance(rep.longrepr, tuple) else str(rep.longrepr)]
        elif rep.failed:
            exc = call.excinfo
            is_assert = exc is not None and exc.errisinstance(AssertionError)
            c.status = "FAIL" if is_assert else report.ERROR
            c.notes.append(f"{exc.typename}: {str(exc.value)[:300]}" if exc else "failed")
        else:
            c.finalize()
            if c.status == "FAIL":  # 判定为 FAIL 但用例没抛异常：让 pytest 也失败，退出码才对
                rep.outcome = "failed"
                rep.longrepr = "阈值判定未通过：" + "; ".join(f"{v.name}={v.value:g} !{v.op} {v.threshold:g}" for v in c.verdicts if v.status == "FAIL")
    elif rep.when == "setup" and rep.failed:
        c.status = report.ERROR
        c.notes.append("fixture 出错：" + str(call.excinfo.value)[:300] if call.excinfo else "setup failed")
    elif rep.when == "teardown" and rep.failed:
        # E-13：teardown 失败（留证写盘、收尾清理等）也要算进用例状态，不能静默丢弃。
        exc = call.excinfo
        c.status = report.ERROR
        c.notes.append("teardown 出错：" + (f"{exc.typename}: {str(exc.value)[:300]}" if exc else "failed"))


def pytest_sessionfinish(session, exitstatus):  # noqa: ANN001, ARG001
    """**无条件**写分报告（E-06）：0 个用例也要留一份（说明这一层什么都没跑），不能因为空就静默消失。"""
    opt = session.config.getoption("--e2e-run-dir")
    d = Path(opt) if opt else paths.new_run_dir()
    level = session.config.getoption("--e2e-level") or ("l3" if any(c.level == "l3" for c in _CASES) else "l1")
    rep = report.build(_CASES, level=level, started_at=_STARTED, env={c.id: c.detail for c in env_check.run_all() if c.status != "ok"})
    # 分层写 report-<层>.json；scripts/e2e.sh 用 ptt_e2e.aggregate 合并成 report.json（单跑 pytest 时直接看分报告）
    j, m = report.write(rep, d, stem=f"report-{level}")
    print(f"\n[e2e] 报告：{m}" + ("" if _CASES else "（本层没有收集到任何用例）"))
