#!/usr/bin/env python3
"""CI 选组策略：默认照常全跑，贴标签才跳过；组构建永远全量。

单一判定点：`.github/workflows/ci.yml` 的 `changes` 作业调用本模块，其余作业只读它的输出，
所以「谁能跳过什么」只在这里写一次。

- `pull_request`：mac / frontend / e2e 与改动分类一致，照常运行；`ci:skip-mac`、
  `ci:skip-frontend`、`ci:skip-e2e` 各自跳过一组，`ci:force-full` 压过一切 skip。
- push 到 main：默认没有 mac（PR 上跑过的那棵树不重复占档期）；但合入的 PR 带过
  `ci:skip-mac` 时补跑一整轮全量——合并队列没了，跳过就是唯一没有第二道的地方。
- `merge_group`：全量。规则集里的合并队列已移除，这段判定留着只为将来重启队列时仍成立
  （标签改不了它，`_assert_full` 显式断言）。
- `workflow_dispatch` / `workflow_call`（发布演练）：全跑。

标签只对允许名单（`ALLOWED_ACTORS`）内的人生效：名单外的人贴的 `ci:*` 标签整体忽略并按
默认跑——标签只能让 CI 更严，不能更松。当前 bot 与维护者同用一个 GitHub 账号，所以这一层
挡的是外部协作者（审计在 `CI OK` 的 step summary）；等 bot 有独立身份，把 owner 的账号写进
`ALLOWED_ACTORS` 即收紧，判定逻辑不用改。

用法：python3 -I scripts/ci_policy.py --event pull_request --labels ci:skip-mac --sender Lux2026 \
          --rust true --frontend true --github-output <path>
退出码：0 成功；1 自检失败（--selftest）或断言不成立；2 用法错误。
"""
from __future__ import annotations

import argparse
import sys

# 允许使用标签的人。名单外的标签整体忽略。
ALLOWED_ACTORS = ("Lux2026",)

LABEL_SKIP_MAC = "ci:skip-mac"
LABEL_SKIP_FRONTEND = "ci:skip-frontend"
LABEL_SKIP_E2E = "ci:skip-e2e"
LABEL_FORCE_FULL = "ci:force-full"
KNOWN_LABELS = frozenset({LABEL_SKIP_MAC, LABEL_SKIP_FRONTEND, LABEL_SKIP_E2E, LABEL_FORCE_FULL})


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


def decide(
    event: str,
    labels: list[str],
    sender: str = "",
    rust_changed: bool = True,
    frontend_changed: bool = True,
    label_changed: str = "",
) -> Decision:
    """按事件、标签与改动分类给出本轮要跑的作业组。"""
    reasons: list[str] = []

    if event == "merge_group":
        # 队列构建永远全量：这是规则，不是优化项。组提交上没有 PR 标签，也没有任何开关能减少它。
        return _assert_full(Decision(True, True, True, ["merge queue: always full"]), "merge_group")

    if not event or event == "push":
        # A main push carries the tree a merged PR landed. By default it runs no mac: the PR already
        # ran it on the same tree, and repeating it would take a slot from a PR still queued.
        # If that PR skipped mac, this is the one place the tree can still get a macOS run — the
        # merge queue is gone — so the whole round comes back. Only mac: a PR that skipped just
        # frontend or e2e is already covered by this push.
        if LABEL_SKIP_MAC in set(labels):
            return _assert_full(
                Decision(
                    True,
                    True,
                    True,
                    [f"main push: the merged PR carried {LABEL_SKIP_MAC}, ran a full round"],
                ),
                "push backfill",
            )
        return Decision(False, True, True, ["main push: nothing skipped, no mac"])

    if event != "pull_request":
        # 发布演练（workflow_call）与手动触发没有 PR 上下文：全量。
        return _assert_full(
            Decision(True, True, True, [f"{event or 'manual'}: full build"]), event or "manual"
        )

    given = set(labels)
    ci_labels = sorted(label for label in given if label.startswith("ci:"))
    unknown = [label for label in ci_labels if label not in KNOWN_LABELS]

    if ci_labels and sender not in ALLOWED_ACTORS:
        # 不可信的标签只能让 CI 更严：整体忽略，按默认跑。
        reasons.append(f"ignore {', '.join(ci_labels)} ({sender or 'unknown'} is not allowed)")
        given = set()
        unknown = []
    elif label_changed:
        # 只有标签事件那次运行知道是谁动了标签；之后的重跑只知道标签在。
        reasons.append(f"{label_changed} by {sender or 'unknown'}")
    if unknown:
        reasons.append(f"ignore unknown labels: {', '.join(unknown)}")

    if LABEL_FORCE_FULL in given:
        return Decision(True, True, True, reasons + [f"{LABEL_FORCE_FULL}: full build"])

    mac = rust_changed
    if LABEL_SKIP_MAC in given:
        mac = False
        reasons.append(f"{LABEL_SKIP_MAC}: mac skipped")
    elif not rust_changed:
        reasons.append("mac: no matching change")
    frontend = frontend_changed and LABEL_SKIP_FRONTEND not in given
    if LABEL_SKIP_FRONTEND in given:
        reasons.append(f"{LABEL_SKIP_FRONTEND}: frontend skipped")
    elif not frontend_changed:
        reasons.append("frontend: no matching change")
    e2e = LABEL_SKIP_E2E not in given
    if not e2e:
        reasons.append(f"{LABEL_SKIP_E2E}: e2e skipped")

    return Decision(mac, frontend, e2e, reasons)


# --- 自检 ---------------------------------------------------------------------
def _selftest() -> int:
    failures: list[str] = []

    def check(name: str, decision: Decision, mac: bool, frontend: bool, e2e: bool) -> None:
        actual = (decision.mac, decision.frontend, decision.e2e)
        if actual != (mac, frontend, e2e):
            failures.append(f"{name}: 期望 {(mac, frontend, e2e)}，实际 {actual}")

    owner = ALLOWED_ACTORS[0]

    # 1. 默认全跑。
    check("PR 默认", decide("pull_request", [], owner), True, True, True)

    # 2. 贴 ci:skip-mac 后重跑只少 mac。
    check("PR + ci:skip-mac", decide("pull_request", [LABEL_SKIP_MAC], owner), False, True, True)

    # 3. skip 与 force-full 同时存在时全跑。
    check(
        "PR + ci:skip-mac + ci:force-full",
        decide("pull_request", [LABEL_SKIP_MAC, LABEL_FORCE_FULL], owner),
        True,
        True,
        True,
    )

    # 4. merge_group 事件下无论 payload 里有什么标签都全量。
    for labels in (
        [LABEL_SKIP_MAC, LABEL_SKIP_FRONTEND, LABEL_SKIP_E2E],
        [LABEL_FORCE_FULL],
        [],
    ):
        check(f"merge_group {labels or '无标签'}", decide("merge_group", labels, owner), True, True, True)
    check("merge_group + 名单外标签", decide("merge_group", [LABEL_SKIP_MAC], "stranger"), True, True, True)

    # 其余单项与组合。
    check("PR + ci:skip-frontend", decide("pull_request", [LABEL_SKIP_FRONTEND], owner), True, False, True)
    check("PR + ci:skip-e2e", decide("pull_request", [LABEL_SKIP_E2E], owner), True, True, False)
    check(
        "PR + 三个 skip",
        decide("pull_request", [LABEL_SKIP_MAC, LABEL_SKIP_FRONTEND, LABEL_SKIP_E2E], owner),
        False,
        False,
        False,
    )

    # 改动分类仍决定 mac / frontend 是否本来就要跑。
    check("PR 无 Rust 改动", decide("pull_request", [], owner, rust_changed=False), False, True, True)
    check("PR 无前端改动", decide("pull_request", [], owner, frontend_changed=False), True, False, True)

    # 未知标签不影响判定。
    check(
        "未知标签",
        decide("pull_request", ["docs-approved", "ci:made-up"], owner),
        True,
        True,
        True,
    )

    # 名单外的人贴的标签整体忽略，按默认跑（不能借标签跳过）。
    check(
        "名单外贴 skip",
        decide("pull_request", [LABEL_SKIP_MAC, LABEL_SKIP_E2E], "stranger"),
        True,
        True,
        True,
    )

    # 主分支 push：默认不跑 mac；合入的 PR 跳过过 mac 就补跑全量。
    check("main push", decide("push", [], ""), False, True, True)
    check("main push + 跳过过 mac", decide("push", [LABEL_SKIP_MAC], ""), True, True, True)
    check("main push + 跳过过 mac 与 e2e", decide("push", [LABEL_SKIP_MAC, LABEL_SKIP_E2E], ""), True, True, True)
    check("main push + 只跳了 frontend", decide("push", [LABEL_SKIP_FRONTEND], ""), False, True, True)
    check("workflow_dispatch", decide("workflow_dispatch", [], ""), True, True, True)
    check("workflow_call", decide("workflow_call", [], ""), True, True, True)

    # 输出格式：布尔值必须是 GitHub Actions 认的 true/false。
    outputs = decide("pull_request", [LABEL_SKIP_MAC], owner).as_outputs()
    if outputs["mac"] != "false" or outputs["e2e"] != "true" or "mac skipped" not in outputs["note"]:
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
    parser.add_argument("--sender", default="", help="github.event.sender.login")
    parser.add_argument("--label-changed", default="", help="github.event.label.name")
    parser.add_argument("--rust", default="true", help="改动分类是否命中 Rust（true/false）")
    parser.add_argument("--frontend", default="true", help="改动分类是否命中前端（true/false）")
    parser.add_argument("--github-output", default="", help="写入 $GITHUB_OUTPUT 的文件")
    parser.add_argument("--selftest", action="store_true", help="跑离线自检")
    args = parser.parse_args(argv)

    if args.selftest:
        return _selftest()

    decision = decide(
        event=args.event,
        labels=split_labels(args.labels),
        sender=args.sender,
        rust_changed=_parse_bool(args.rust),
        frontend_changed=_parse_bool(args.frontend),
        label_changed=args.label_changed,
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
