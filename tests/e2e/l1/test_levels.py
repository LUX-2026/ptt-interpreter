"""L1：e2e 层选择、可读层名与 profile 过滤的单测（纯 Python，无设备）。"""

from __future__ import annotations

import tomllib
from pathlib import Path

import pytest

from ptt_e2e import aggregate, catalog, levels, report
from ptt_e2e.paths import REPO


def test_levels_parse_single_all_and_combo():
    assert levels.parse("l1") == ["l1"]
    assert levels.parse("all") == ["l1", "l2", "l3"]  # 永不包含 L4
    assert levels.parse("l1,l2") == ["l1", "l2"]
    # 顺序固定、重复去掉：用户写 l2,l1 也按 l1→l2 跑。
    assert levels.parse("l2,l1,l2") == ["l1", "l2"]
    assert levels.parse("l1, l3") == ["l1", "l3"]
    # --list 的 all 含 L4（只列场景，不执行）。
    assert levels.parse("all", for_list=True) == ["l1", "l2", "l3", "l4"]


def test_levels_parse_rejects_cloud_combinations_and_unknown():
    with pytest.raises(levels.LevelError, match="真实外联层"):
        levels.parse("l1,l4")
    with pytest.raises(levels.LevelError, match="真实外联层"):
        levels.parse("l4,l1")
    assert levels.parse("l4") == ["l4"]  # 单独跑 L4 仍是合法选择（另由 PTT_E2E_CLOUD=1 把关）
    for bad in ("l5", "L1", "", "l1,,l2"):
        with pytest.raises(levels.LevelError):
            levels.parse(bad)


def test_levels_title_uses_readable_names_and_keeps_machine_ids():
    assert levels.title("l1,l2") == "L1 度量与基础设施单测 + L2 Rust 装配测试"
    assert levels.title("l3") == "L3 真实设备端到端"
    assert levels.title("all") == "L1 度量与基础设施单测 + L2 Rust 装配测试 + L3 真实设备端到端"
    # 历史报告里的自由文本不因层名缺失而崩，原样显示。
    assert levels.title("custom") == "custom"


def test_report_title_shows_readable_level_names():
    rep = report.build([report.CaseResult(id="x", level="l1")], level="l1,l2", started_at=0)
    assert rep["level"] == "l1,l2"  # 机器字段不变
    md = report.to_markdown(rep)
    assert md.splitlines()[0] == "# e2e 报告（L1 度量与基础设施单测 + L2 Rust 装配测试）"


def test_catalog_list_accepts_the_same_selection_it_runs():
    text = catalog.render("l1,l2")
    assert "度量与基础设施单测" in text and "Rust 装配测试" in text
    assert "(l1)" in text  # L1 的占位行仍在
    assert "真实设备端到端" not in text and "真实外联层" not in text
    assert "L4-skeleton" not in text
    with pytest.raises(levels.LevelError):
        catalog.render("l1,l4")


def test_aggregate_rejects_an_invalid_level_before_writing(tmp_path: Path):
    (tmp_path / "report-l1.json").write_text("{}")
    with pytest.raises(ValueError, match="真实外联层"):
        aggregate.aggregate(tmp_path, level="l1,l4")


def _filter_terms(expr: str) -> list[str]:
    """把 nextest default-filter 拆成条目（`test(...)` / `binary(...)`），用于比对两组是否互补。"""
    return sorted(x.strip() for x in expr.split(" | ") if x.strip())


def test_nextest_ci_and_realtime_filters_are_complementary():
    """ci 的排除集必须与 realtime 的包含集逐条相同：任一侧漏改，用例就会跑两遍或一遍都不跑。"""
    cfg = tomllib.loads((REPO / ".config" / "nextest.toml").read_text())
    ci = cfg["profile"]["ci"]["default-filter"].strip()
    rt = cfg["profile"]["realtime"]["default-filter"].strip()
    assert ci.startswith("not (") and ci.endswith(")"), ci
    assert _filter_terms(ci[len("not ("):-1]) == _filter_terms(rt)
    # #86：标点 worker 超时用例在两组里都出现（由上面的相等保证，这里点名防止两边一起丢）。
    moved = "listen::ports::punct_tests::worker_is_idle_after_a_timed_out_call"
    assert any(moved in term for term in _filter_terms(rt)), rt


def test_nextest_has_no_duplicate_e2e_profile():
    """L2 用 default profile（junit 由 [profile.default.junit] 输出）；单独的 e2e profile 已退役。"""
    cfg = tomllib.loads((REPO / ".config" / "nextest.toml").read_text())
    assert "e2e" not in cfg["profile"]
    assert cfg["profile"]["default"]["junit"]["path"] == "junit.xml"


def test_e2e_script_pins_the_l2_profile_and_keeps_the_selection_whole():
    """L2 必须显式 `--profile default`：环境里若有 NEXTEST_PROFILE，L2 会换成别的用例集合、
    junit 也会写到别的目录。聚合参数必须是数组逐项传，`--level "l1, l2"` 不能被拆成 `l1,` 和 `l2`。"""
    sh = (REPO / "scripts" / "e2e.sh").read_text()
    nextest_line = next(l for l in sh.splitlines() if "cargo nextest run -p ptt-app" in l)
    assert "--profile default" in nextest_line, nextest_line
    assert 'SELECTED="$RUN_LEVELS"' in sh  # 下游用规范化后的选择，不再回退到原始 $LEVEL
    assert 'AGG=(--level "$SELECTED")' in sh
    assert '"${AGG[@]}"' in sh
    assert "aggregate \"$RUN_ABS\" $AGG" not in sh  # 无引号展开会把带空格的选择拆开
