"""报告：把各用例的结果汇总成 report.json（机器可读）+ report.md（人读），写到 `.cache/e2e/<时间戳>/`。

report.json 顶层：{schema, git_sha, started_at, level, summary{pass,fail,skip,recorded}, env{...}, cases[...], performance{...}}。
每个 case：{id, level, status(PASS/FAIL/SKIP/RECORDED/ERROR), duration_s, verdicts[...], values{...}, notes[...], skip_reasons[...], evidence{...}, performance{...}}。
`performance` 是性能快照（CPU/内存/流水线延迟），见 ptt_e2e/perf.py；顶层 `performance` 是同一份数据的用例汇总表。
文本只回显相似度与长度，不回显识别/翻译全文（全文在 events.ndjson，仅本地）。
"""

from __future__ import annotations

import json
import platform
import time
from dataclasses import dataclass, field
from pathlib import Path

from . import levels, paths
from .thresholds import FAIL, PASS, RECORDED, Verdict

SKIP, ERROR = "SKIP", "ERROR"
SCHEMA = 1


def level_for_nodeid(nodeid: str) -> str:
    """pytest 节点 → 报告层级（l1 | l2 | l3 | l4）。路径优先，避免只靠 marker 漏标时混层。"""
    p = nodeid.replace("\\", "/")
    for level in ("l4", "l3"):
        if p.startswith(f"{level}/") or f"/{level}/" in p:
            return level
    return "l1"


@dataclass
class CaseResult:
    id: str
    level: str  # l1 | l2 | l3 | l4
    status: str = PASS
    duration_s: float = 0.0
    verdicts: list[Verdict] = field(default_factory=list)
    values: dict = field(default_factory=dict)
    notes: list[str] = field(default_factory=list)
    skip_reasons: list[str] = field(default_factory=list)
    evidence: dict = field(default_factory=dict)  # 名称 → 相对路径（失败时留证）
    performance: dict = field(default_factory=dict)  # 性能快照（ptt_e2e/perf.py），可为空

    def add(self, v: Verdict) -> None:
        self.verdicts.append(v)

    def finalize(self) -> "CaseResult":
        """状态由判定汇总：有 FAIL → FAIL；否则有 RECORDED → RECORDED；否则 PASS。SKIP/ERROR 保持。

        `soft`（性能快照等只记录项）不进状态，否则强制期的每条 L3 用例都会因性能项永远停在 RECORDED。
        """
        if self.status in (SKIP, ERROR):
            return self
        sts = {v.status for v in self.verdicts if not v.soft}
        self.status = FAIL if FAIL in sts else (RECORDED if RECORDED in sts else PASS)
        return self

    def as_dict(self) -> dict:
        d = {k: getattr(self, k) for k in ("id", "level", "status", "duration_s", "values", "notes", "skip_reasons", "evidence", "performance")}
        d["verdicts"] = [v.as_dict() for v in self.verdicts]
        return d


def summarize(cases: list[CaseResult]) -> dict:
    s = {"pass": 0, "fail": 0, "skip": 0, "recorded": 0, "error": 0}
    for c in cases:
        s[c.status.lower()] += 1
    return s


def build(cases: list[CaseResult], *, level: str, started_at: float, env: dict | None = None,
          git_sha: str | None = None) -> dict:
    """`git_sha` 由调用方显式给出时以它为准（CI 门禁必须绑定 job 传入的提交，不能现场猜 HEAD）。"""
    return {
        "schema": SCHEMA,
        "git_sha": git_sha if git_sha is not None else paths.git_sha(),
        "started_at": time.strftime("%Y-%m-%dT%H:%M:%S%z", time.localtime(started_at)),
        "level": level,
        "host": {"platform": platform.platform(), "python": platform.python_version()},
        "env": env or {},
        "summary": summarize(cases),
        "cases": [c.as_dict() for c in cases],
        # 性能汇总表：用例 id → 快照（与 cases[].performance 同一份数据，便于横向对比同一 git sha 的多轮运行）
        "performance": {c.id: c.performance for c in cases if c.performance},
    }


_PERF_LATENCY_KEYS = ("feed_to_on_air_ms", "release_to_confirm_ms", "confirm_to_on_air_ms",
                      "release_to_on_air_ms", "press_to_mic_ready_ms")


def _perf_markdown(cases: list[dict]) -> list[str]:
    rows = [c for c in cases if c.get("performance")]
    if not rows:
        return []
    out = ["## 性能", "",
           "- 来源：`sys_stats`（1Hz，spec/ipc/01，`PTT_E2E=1` 时产品发送、H1 落盘）优先；收不到时退回 `ps` 采样被测进程（`source=ps`），"
           "两者不可直接比较。`perf.*` 阈值只记录不判定（性能数据不让用例失败）。",
           "- 延迟只用 H1 事件流的 app 内单调毫秒；无对应事件的分段列在 `uncovered`（见 report.json）。", ""]
    for c in rows:
        p = c["performance"]
        def fmt(v):  # noqa: ANN001
            return "—" if v is None else f"{v:g}"
        line = (f"- **{c['id']}**：CPU 均值 {fmt(p.get('cpu_pct_avg'))}%｜峰值 {fmt(p.get('cpu_pct_peak'))}%"
                f"｜内存 均值 {fmt(p.get('mem_mb_avg'))} MB｜峰值 {fmt(p.get('mem_mb_peak'))} MB"
                f"（来源 {p.get('source') or '无'}，样本 {p.get('samples', 0)}，窗口 {p.get('window_ms', 0)} ms）")
        out.append(line)
        lat = p.get("latency_ms") or {}
        segs = [f"`{k}`={lat[k].get('first_ms')} ms" for k in _PERF_LATENCY_KEYS
                if isinstance(lat.get(k), dict) and lat[k].get("first_ms") is not None]
        if segs:
            out.append("  - 流水线（首次）：" + "｜".join(segs))
        logged = p.get("app_log_latency_ms") or {}
        if logged:
            out.append("  - 阶段打点（均值）：" + "｜".join(
                f"`{k}`={v.get('avg_ms')} ms×{v.get('count')}" for k, v in logged.items()))
        if p.get("sys_stats", {}).get("available") is False:
            out.append(f"  - 注：{p['sys_stats'].get('reason')}")
    out.append("")
    return out


def to_markdown(rep: dict) -> str:
    s = rep["summary"]
    icon = {"PASS": "通过", "FAIL": "失败", "SKIP": "跳过（未验证）", "RECORDED": "只记录（未判定）", "ERROR": "出错"}
    lines = [
        f"# e2e 报告（{levels.title(rep['level'])}）", "",
        f"- git：`{rep['git_sha'][:12]}`　时间：{rep['started_at']}",
        f"- 汇总：通过 {s['pass']}｜失败 {s['fail']}｜出错 {s['error']}｜只记录 {s['recorded']}｜跳过 {s['skip']}",
        "- 说明：SKIP = 未验证，**不算通过**；RECORDED = 该项不判定（`pending` 待查或性能等只记录项），不进 PASS 数但也不拦门禁（见 tests/e2e/thresholds.toml）。",
        "- 局限：转写用与 app 同一套本地模型（同模型自证），只能发现丢字/截断/断续等管线破坏，不能发现模型本身的偏差。", "",
    ]
    if rep["level"] == "l4":
        lines += ["## e2e L4（真实外联层）", "",
                  "- 本报告只代表真实外联层证据（默认关闭、可能联网/计费/出声）；"
                  "`ptt_e2e.gate` 不读取 l4，失败/缺失不影响发布门禁。", ""]
    for c in rep["cases"]:
        lines.append(f"## {c['id']}　{icon.get(c['status'], c['status'])}（{c['duration_s']:.1f}s）")
        for r in c["skip_reasons"]:
            lines.append(f"- 缺项：{r}")
        for v in c["verdicts"]:
            pend = f"　**待查**：{v['pending']}" if v.get("pending") else ""
            lines.append(f"- `{v['name']}` = {v['value']:g}（要求 {v['op']} {v['threshold']:g}）→ {icon.get(v['status'], v['status'])}{pend}")
        for k, val in c["values"].items():
            if k.startswith("tts.engine"):
                # N-1156：实际出声来源（解析后的槽来源，不是配置原值）；字符串不是“数值”。
                lines.append(f"- 出声引擎 `{k}`：{val}")
            else:
                lines.append(f"- 数值 `{k}`：{val}")
        for n in c["notes"]:
            lines.append(f"- 注：{n}")
        for k, p in c["evidence"].items():
            lines.append(f"- 留证 {k}：`{p}`")
        lines.append("")
    lines += _perf_markdown(rep["cases"])
    return "\n".join(lines)


def write(rep: dict, run_dir: Path, stem: str = "report") -> tuple[Path, Path]:
    run_dir.mkdir(parents=True, exist_ok=True)
    j, m = run_dir / f"{stem}.json", run_dir / f"{stem}.md"
    # 先渲染 Markdown：字段坏掉时在写任何文件前就失败，不能先落一份 report.json 再崩。
    md = to_markdown(rep)
    j.write_text(json.dumps(rep, ensure_ascii=False, indent=1))
    m.write_text(md)
    return j, m


def exit_code(rep: dict) -> int:
    """失败/出错 → 1；其余（含全 SKIP/RECORDED）→ 0。SKIP 不当通过，但也不当失败（缺条件不是缺陷）。"""
    s = rep["summary"]
    return 1 if (s["fail"] or s["error"]) else 0
