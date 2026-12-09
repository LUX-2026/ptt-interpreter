#!/usr/bin/env python3
"""CI 选组策略：默认照常全跑，贴标签才跳过；组构建永远全量。

单一判定点：`.github/workflows/ci.yml` 的 `changes` 作业调用本模块，其余作业只读它的输出，
所以「谁能跳过什么」只在这里写一次。

- `pull_request`：mac / frontend / e2e 与改动分类一致，照常运行；`SKIP_MAC`、
  `SKIP_FRONTEND`、`SKIP_E2E` 各自跳过一组。
- push 到 main：默认没有 mac（PR 上跑过的那棵树不重复占档期）；但合入的 PR 带过 `SKIP_MAC`
  时补跑一整轮全量——合并队列已删，跳过就是唯一没有第二道的地方。
- `merge_group`：全量。规则集里的合并队列已移除，这段判定留着只为将来重启队列时仍成立
  （标签改不了它，`_assert_full` 显式断言）。

标签只对允许名单（`ALLOWED_ACTORS`）内的人贴的才算数：标签的「谁贴的」取自 issue timeline
的 `labeled` 事件（`--label-actors`，由 workflow 查好传入），名单外的人贴的标签忽略并按默认
跑——标签只能让 CI 更严，不能更松。当前 bot 与维护者同用一个 GitHub 账号，所以这一层挡的
是外部协作者（审计在 `CI OK` 的 step summary）；等 bot 有独立身份，把 owner 的账号写进
`ALLOWED_ACTORS` 即收紧，判定逻辑不用改。

用法：python3 -I scripts/ci_policy.py --event pull_request --labels SKIP_MAC \
          --label-actors SKIP_MAC=Lux2026 --github-output <path>
退出码：0 成功；1 自检失败（--selftest）或断言不成立；2 用法错误。
"""
from __future__ import annotations

import argparse
import sys

# 允许使用标签的人。名单外的标签整体忽略。
ALLOWED_ACTORS = ("Lux2026",)

LABEL_SKIP_MAC = "SKIP_MAC"
LABEL_SKIP_FRONTEND = "SKIP_FRONTEND"
LABEL_SKIP_E2E = "SKIP_E2E"
KNOWN_LABELS = frozenset({LABEL_SKIP_MAC, LABEL_SKIP_FRONTEND, LABEL_SKIP_E2E})

# 写进 `CI OK` summary 的人话：标签名本身不说明跳掉的是什么，摘要要说清。
EFFECTS = {
    LABEL_SKIP_MAC: "macOS Rust job and tests not run this time",
    LABEL_SKIP_FRONTEND: "frontend check, tests and UI smoke not run this time",
    LABEL_SKIP_E2E: "E2E layer not run this time",
}


class Decision:
    """一组作业是否运行，以及写进 `CI OK` summary 的理由。"""

    __slots__ = ("mac", "frontend", "e2e", "reasons")

    def __init__(self, mac: bool, frontend: bool, e2e: bool, reasons: list[str]):
        self.mac = mac
        self.frontend = frontend
        self.e2e = e2e
        self.reasons = reasons

    @property
    def note(self) -> str:
        return "; ".join(self.reasons)

    def as_outputs(self) -> dict[str, str]:
        return {
            "mac": "true" if self.mac else "false",
            "frontend": "true" if self.frontend else "false",
            "e2e": "true" if self.e2e else "false",
            "note": self.note,
        }


def _assert_full(decision: Decision, where: str) -> Decision:
    """组构建必须全量：断言而不是靠条件表达式，改坏了直接炸，不会静默少跑。"""
    if not (decision.mac and decision.frontend and decision.e2e):
        raise AssertionError(
            f"{where} 必须全量，实际为 mac={decision.mac} frontend={decision.frontend} e2e={decision.e2e}"
        )
    return decision


def _parse_bool(value: str | None) -> bool:
    return str(value or "").strip().lower() in {"1", "true", "yes", "on"}


def split_labels(raw: str | None) -> list[str]:
    return [item.strip() for item in (raw or "").split(",") if item.strip()]


def parse_actors(raw: str | None) -> dict[str, str]:
    """`SKIP_MAC=Lux2026,SKIP_E2E=alice` -> {标签: 贴的人}。"""
    actors: dict[str, str] = {}
    for item in (raw or "").split(","):
        name, _, actor = item.strip().partition("=")
        if name and actor:
            actors[name.strip()] = actor.strip()
    return actors


def decide(
    event: str,
    labels: list[str],
    label_actors: dict[str, str] | None = None,
    label_changed: str = "",
    sender: str = "",
    rust_changed: bool = True,
    frontend_changed: bool = True,
) -> Decision:
    """按事件、标签、贴标签的人与改动分类给出本轮要跑的作业组。"""
    reasons: list[str] = []
    actors = label_actors or {}

    if event == "merge_group":
        # 组构建永远全量：这是规则，不是优化项。组提交上没有 PR 标签，也没有任何开关能减少它。
        return _assert_full(Decision(True, True, True, ["merge queue: always full"]), "merge_group")

    if not event or event == "push":
        # A push carries the tree a merged PR landed. It runs no mac: the PR already ran it on the
        # same tree, and repeating it would take a slot from a PR still queued. A PR that skipped
        # mac is covered by `backfill_needed` in its own workflow, not here — a main run can be
        # replaced by the next push while it waits, and that would silently drop the backfill.
        # `rust_changed` is false on a push to main (the diff step says so); keeping it in the
        # decision keeps a push to any other branch honest if one is ever added.
        return Decision(
            rust_changed,
            True,
            True,
            ["push: nothing skipped" + (", no mac" if not rust_changed else "")],
        )

    if event != "pull_request":
        # 发布演练（workflow_call）与手动触发没有 PR 上下文：全量。
        return _assert_full(
            Decision(True, True, True, [f"{event or 'manual'}: full build"]), event or "manual"
        )

    given = set(labels)
    known = sorted(label for label in given if label in KNOWN_LABELS)
    unknown = sorted(label for label in given if label.startswith("SKIP_") and label not in KNOWN_LABELS)
    if unknown:
        reasons.append(f"ignore unknown labels: {', '.join(unknown)}")

    # 「谁贴的」：timeline 里该标签最近一次 labeled 事件的 actor；刚贴的那次事件可能还没进
    # timeline，用同一个事件带上的 sender 补上。
    effective: set[str] = set()
    for label in known:
        # The label this event just touched is attributed to the event's own sender, never to an
        # older timeline entry: otherwise a label an outsider removes and re-applies could be
        # credited to whoever applied it months ago.
        actor = sender if label == label_changed else actors.get(label, "")
        if actor in ALLOWED_ACTORS:
            effective.add(label)
            reasons.append(f"{label} (applied by {actor}): {EFFECTS[label]}")
        else:
            reasons.append(
                f"{label} (applied by {actor or 'unknown'}) ignored: not on the allowlist, "
                f"nothing is skipped for it"
            )

    mac = rust_changed
    if LABEL_SKIP_MAC in effective:
        mac = False
    elif not rust_changed:
        reasons.append("macOS Rust job: no matching change")
    frontend = frontend_changed and LABEL_SKIP_FRONTEND not in effective
    if not frontend_changed:
        reasons.append("frontend: no matching change")
    elif LABEL_SKIP_FRONTEND not in effective:
        reasons.append("frontend: runs")
    e2e = LABEL_SKIP_E2E not in effective
    if e2e:
        reasons.append("E2E layer: runs")

    return Decision(mac, frontend, e2e, reasons)


def backfill_needed(merged_labels: list[str], lookup: str = "ok") -> tuple[bool, str]:
    """main push 是否要补跑一整轮全量（在 `.github/workflows/ci-backfill.yml` 里用）。"""
    if lookup != "ok":
        # 读不出标签就不敢说「没跳过」：补跑是安全的一侧。
        return True, "could not read the merged pull request's labels"
    if LABEL_SKIP_MAC in set(merged_labels):
        return True, f"the merged pull request carried {LABEL_SKIP_MAC}"
    return False, "the merged pull request skipped nothing"


# --- 自检 ---------------------------------------------------------------------
def _selftest() -> int:
    failures: list[str] = []

    def check(name: str, decision: Decision, mac: bool, frontend: bool, e2e: bool) -> None:
        actual = (decision.mac, decision.frontend, decision.e2e)
        if actual != (mac, frontend, e2e):
            failures.append(f"{name}: 期望 {(mac, frontend, e2e)}，实际 {actual}")

    owner = ALLOWED_ACTORS[0]

    # 1. 无标签：全跑，与今天一致。
    check("PR 无标签", decide("pull_request", [], {}, "", owner), True, True, True)

    # 2. 贴 SKIP_MAC 重跑：只少 mac。
    check(
        "PR + SKIP_MAC",
        decide("pull_request", [LABEL_SKIP_MAC], {LABEL_SKIP_MAC: owner}, "", owner),
        False,
        True,
        True,
    )

    # 3. 名单外的人贴同样的标签：仍全跑。
    check(
        "PR + 名单外 SKIP_MAC",
        decide("pull_request", [LABEL_SKIP_MAC], {LABEL_SKIP_MAC: "stranger"}, "", "stranger"),
        True,
        True,
        True,
    )
    # 刚贴的那次事件可能还没进 timeline：用事件自带的 sender 补。
    check(
        "PR + 刚贴 SKIP_MAC",
        decide("pull_request", [LABEL_SKIP_MAC], {}, LABEL_SKIP_MAC, owner),
        False,
        True,
        True,
    )
    check(
        "PR + 刚被名单外的人贴",
        decide("pull_request", [LABEL_SKIP_MAC], {}, LABEL_SKIP_MAC, "stranger"),
        True,
        True,
        True,
    )
    # 刚被外人重贴时，timeline 里 owner 的旧记录不能把他洗白。
    check(
        "PR + 外人重贴，timeline 是 owner 旧记录",
        decide("pull_request", [LABEL_SKIP_MAC], {LABEL_SKIP_MAC: owner}, LABEL_SKIP_MAC, "stranger"),
        True,
        True,
        True,
    )

    # 4. merge_group：无论 payload 里有什么标签都全量。
    for labels in ([LABEL_SKIP_MAC, LABEL_SKIP_FRONTEND, LABEL_SKIP_E2E], [], ["SKIP_MAC"]):
        check(f"merge_group {labels or '无标签'}", decide("merge_group", labels, {}, "", owner), True, True, True)

    # 其余单项与组合。
    check(
        "PR + SKIP_FRONTEND",
        decide("pull_request", [LABEL_SKIP_FRONTEND], {LABEL_SKIP_FRONTEND: owner}, "", owner),
        True,
        False,
        True,
    )
    check(
        "PR + SKIP_E2E",
        decide("pull_request", [LABEL_SKIP_E2E], {LABEL_SKIP_E2E: owner}, "", owner),
        True,
        True,
        False,
    )
    check(
        "PR + 三个标签",
        decide(
            "pull_request",
            [LABEL_SKIP_MAC, LABEL_SKIP_FRONTEND, LABEL_SKIP_E2E],
            {LABEL_SKIP_MAC: owner, LABEL_SKIP_FRONTEND: owner, LABEL_SKIP_E2E: owner},
            "",
            owner,
        ),
        False,
        False,
        False,
    )

    # 改动分类仍决定 mac / frontend 是否本来就要跑。
    check("PR 无 Rust 改动", decide("pull_request", [], {}, "", owner, rust_changed=False), False, True, True)
    check("PR 无前端改动", decide("pull_request", [], {}, "", owner, frontend_changed=False), True, False, True)

    # 未知标签不影响判定。
    check("未知标签", decide("pull_request", ["docs-approved", "SKIP_EVERYTHING"], {}, "", owner), True, True, True)

    # 主分支 push（改动分类已判 rust=false）：默认不跑 mac；合入的 PR 跳过过 mac 就补跑全量。
    check("main push", decide("push", [], {}, "", "", rust_changed=False), False, True, True)
    # 带 SKIP_MAC 的 main push 由 backfill 另跑一整轮，decide 这里仍是「不跑 mac」。
    check(
        "main push + 跳过过 mac（补跑另算）",
        decide("push", [LABEL_SKIP_MAC], {}, "", "", rust_changed=False),
        False,
        True,
        True,
    )
    check(
        "main push + 只跳了 frontend",
        decide("push", [LABEL_SKIP_FRONTEND], {}, "", "", rust_changed=False),
        False,
        True,
        True,
    )
    # 其它分支的 push（以后若加）仍由改动分类决定 mac。
    check("非 main push + rust 有改动", decide("push", [], {}, "", "", rust_changed=True), True, True, True)
    check("workflow_dispatch", decide("workflow_dispatch", [], {}, "", ""), True, True, True)
    check("workflow_call", decide("workflow_call", [], {}, "", ""), True, True, True)

    # 补跑判定：只有「读到了标签且带 SKIP_MAC」才真跳过；读不到一律补跑。
    for name, labels, lookup, want in (
        ("补跑：带 SKIP_MAC", [LABEL_SKIP_MAC], "ok", True),
        ("补跑：只跳了 frontend", [LABEL_SKIP_FRONTEND], "ok", False),
        ("补跑：没有标签", [], "ok", False),
        ("补跑：读不到标签", [], "failed", True),
    ):
        got, _ = backfill_needed(labels, lookup)
        if got != want:
            failures.append(f"{name}: 期望 {want}，实际 {got}")

    # 输出格式：布尔值必须是 GitHub Actions 认的 true/false，摘要里要看得到是谁贴的。
    outputs = decide(
        "pull_request", [LABEL_SKIP_MAC], {LABEL_SKIP_MAC: owner}, "", owner
    ).as_outputs()
    if outputs["mac"] != "false" or outputs["e2e"] != "true" or owner not in outputs["note"]:
        failures.append(f"as_outputs: {outputs}")

    # 显式断言确实会炸：全量为假时必须报错，而不是静默返回。
    try:
        _assert_full(Decision(True, True, False, []), "selftest")
    except AssertionError:
        pass
    else:
        failures.append("_assert_full: 少跑 e2e 时没有报错")

    for failure in failures:
        print(f"FAIL {failure}")
    print(f"ci policy 自检：{'失败' if failures else '通过'}（{len(failures)} 项失败）")
    return 1 if failures else 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="CI 选组策略")
    parser.add_argument("--event", default="", help="github.event_name")
    parser.add_argument("--labels", default="", help="逗号分隔的 PR 标签")
    parser.add_argument("--label-actors", default="", help="标签=贴的人，逗号分隔")
    parser.add_argument("--label-changed", default="", help="github.event.label.name")
    parser.add_argument("--sender", default="", help="github.event.sender.login")
    parser.add_argument("--rust", default="true", help="改动分类是否命中 Rust（true/false）")
    parser.add_argument("--frontend", default="true", help="改动分类是否命中前端（true/false）")
    parser.add_argument("--backfill", action="store_true", help="只算 main push 是否需要补跑全量")
    parser.add_argument("--merged-labels", default="", help="合入的 PR 的标签，逗号分隔")
    parser.add_argument("--merged-lookup", default="ok", help="反查合入 PR 是否成功（ok/failed）")
    parser.add_argument("--github-output", default="", help="写入 $GITHUB_OUTPUT 的文件")
    parser.add_argument("--selftest", action="store_true", help="跑离线自检")
    args = parser.parse_args(argv)

    if args.selftest:
        return _selftest()

    if args.backfill:
        needed, reason = backfill_needed(split_labels(args.merged_labels), args.merged_lookup)
        if args.github_output:
            with open(args.github_output, "a", encoding="utf-8") as handle:
                handle.write(f"backfill={'true' if needed else 'false'}\nreason={reason}\n")
        print(f"backfill={needed} :: {reason}")
        return 0

    decision = decide(
        event=args.event,
        labels=split_labels(args.labels),
        label_actors=parse_actors(args.label_actors),
        label_changed=args.label_changed,
        sender=args.sender,
        rust_changed=_parse_bool(args.rust),
        frontend_changed=_parse_bool(args.frontend),
    )
    if args.github_output:
        with open(args.github_output, "a", encoding="utf-8") as handle:
            for key, value in decision.as_outputs().items():
                handle.write(f"{key}={value}\n")
    print(f"mac={decision.mac} frontend={decision.frontend} e2e={decision.e2e} :: {decision.note}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except AssertionError as exc:
        print(f"ci policy: {exc}", file=sys.stderr)
        sys.exit(1)
