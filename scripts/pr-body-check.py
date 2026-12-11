#!/usr/bin/env python3
"""Check a pull request's body and diff against the repo's review contract.

Runs from the base commit (never from the PR head) so a PR cannot edit its own gate.
Only stdlib; Python 3.12+.

What it enforces:
  * every required template section has content;
  * an issue link, or an explicit "no issue" reason;
  * a front-end visual change ships a GitHub-hosted screenshot with a caption;
  * a spec/ change is named in the contract section;
  * no gate was loosened (allows in any spelling, workspace lints, clippy.toml,
    CI selectors, #[ignore]/#[cfg_attr(…, ignore)], focused/skipped/todo tests,
    deleted tests) without a stated reason;
  * the docs-approved rule in check-docs-manifest.py still fires: its head copy is read
    for the path list and run in a throwaway repository, and narrowing either the list
    or the guard blocks even with a stated reason, since it would approve itself;
  * the evidence section carries a command, not just a verdict.

It also warns, without blocking, when a changed documentation path is missing from the
body's `Docs touched:` list.

Usage:
  python3 -I scripts/pr-body-check.py                       # reads GITHUB_EVENT_PATH and git
  python3 -I scripts/pr-body-check.py --base SHA --head REF
  python3 -I scripts/pr-body-check.py --selftest            # no network; a temp repo tests the merge base
"""

from __future__ import annotations

import argparse
import ast
import json
import os
import re
import subprocess
import sys
import tempfile
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path

# --- template contract -------------------------------------------------------

# Canonical section key -> accepted headings (normalized by norm_heading()).
SECTION_ALIASES = {
    "intent": ["意图", "目的", "intent", "why", "purpose"],
    "issue": ["关联issue", "issue", "linkedissue", "关联的issue"],
    "changes": ["改动内容", "改动", "changes", "whatchanged"],
    "evidence": ["测试证据", "证据", "evidence", "tests", "testevidence"],
    "contract": ["契约变更", "契约", "contract", "contractchanges"],
    "security": ["安全与隐私", "安全", "security", "securityandprivacy"],
    "ai": ["ai辅助声明", "ai协助声明", "ai", "aideclaration", "aiassistance"],
    "ui": ["ui", "界面", "截图", "screenshots"],
}
SECTION_LABELS = {
    "intent": "意图 / Intent",
    "issue": "关联 Issue",
    "changes": "改动内容 / Changes",
    "evidence": "测试证据 / Evidence",
    "contract": "契约变更 / Contract",
    "security": "安全与隐私 / Security",
    "ai": "AI 辅助声明 / AI",
    "ui": "UI（截图）",
}
REQUIRED_SECTIONS = ("intent", "issue", "changes", "evidence", "contract", "security", "ai")

# Files whose change can loosen a gate; touching one needs a "test changes:" line.
# Paths, not contents: pr-check.yml fetches only the PR's changed paths (no head
# checkout), and a PR could delete the checking branch that content matching
# would have to find. `check-*` stays a pattern so the next gate script needs no
# registration (a forgotten name is caught by check-scripts.py's orphan check).
# Generators are listed only when a gate runs their read-only `--check` mode;
# e2e.sh, the verify-* probes, mutation-check.sh and contrast-check.py are the
# read-only gates that live outside `check-*`.
GATE_PATTERNS = (
    r"^\.github/workflows/[^/]+\.ya?ml$",
    r"^\.github/ci-paths\.yml$",
    r"^scripts/check(?:[-_.][^/]*)?\.(?:sh|py)$",
    r"^scripts/(?:gen-bindings\.sh|gen-licenses\.sh|gen-settings-defaults\.py|gen-settings-ranges\.py)$",
    r"^scripts/e2e\.sh$",
    r"^scripts/(?:verify-(?:dmg|models|pack-offline|signing-dr)|mutation-check)\.sh$",
    r"^scripts/contrast-check\.py$",
    r"^scripts/ci-changed-groups\.sh$",
    r"^scripts/pr-body-check\.py$",
    r"^scripts/py/check_[^/]+\.py$",
    r"^(?:about|nextest|clippy|deny|rust-toolchain)\.toml$",
    r"^\.config/nextest\.toml$",
    r"^\.gitleaks\.toml$",
    r"^\.cargo/config\.toml$",
)


def is_gate_file(path: str) -> bool:
    return any(re.match(pattern, path) for pattern in GATE_PATTERNS)


# The file that decides which paths need the maintainer's docs-approved label. Its own job checks
# out the PR head, so the copy that evaluates the label rule is the PR's; this checker runs from
# the base and puts the head copy to work instead of reading it. `SENSITIVE_PATHS.clear()` after
# the literal, a second assignment, a guard moved into a comment or a different label all read
# like the real thing and all let an unlabelled change through, so text cannot answer this.
APPROVAL_FILE = "scripts/check-docs-manifest.py"
APPROVAL_PROBE_TIMEOUT = 120
# Empty outside `--selftest`, which pushes a subset while it runs the approval cases: each probe
# is a full run of the checker, and the self-test needs behaviour, not coverage. The production
# rule lives in `approval_probe_targets`, which the self-test asserts returns every entry.
_SELFTEST_PROBE_TARGETS: list[set[str]] = []


def sensitive_entries(source: str) -> set[str] | None:
    """Effective `SENSITIVE_PATHS` of module source, or None when it cannot be trusted.

    Reads the module-level set assignment and resolves the names it may use (`MANIFEST_PATH` and
    friends, bound to string constants above it). Anything that needs the file to run to know the
    final set — a second assignment, an augmented assignment, a call such as `.clear()` — returns
    None, so the caller reports it instead of trusting a stale literal.
    """
    try:
        tree = ast.parse(source)
    except SyntaxError:
        return None
    constants: dict[str, str] = {}
    values: list[ast.expr] = []
    trusted = True

    def scan(nodes) -> None:
        nonlocal trusted
        for node in nodes:
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                continue  # only module-level code runs when the module is loaded
            if isinstance(node, ast.Assign):
                for target in node.targets:
                    if isinstance(target, ast.Name) and target.id == "SENSITIVE_PATHS":
                        values.append(node.value)
                    elif (
                        isinstance(target, ast.Name)
                        and isinstance(node.value, ast.Constant)
                        and isinstance(node.value.value, str)
                    ):
                        constants[target.id] = node.value.value
                    elif isinstance(target, (ast.Attribute, ast.Subscript)):
                        if isinstance(target.value, ast.Name) and target.value.id == "SENSITIVE_PATHS":
                            trusted = False
            elif isinstance(node, ast.AnnAssign):
                if isinstance(node.target, ast.Name) and node.target.id == "SENSITIVE_PATHS":
                    if node.value is None:
                        trusted = False
                    else:
                        values.append(node.value)
            elif isinstance(node, ast.AugAssign):
                if isinstance(node.target, ast.Name) and node.target.id == "SENSITIVE_PATHS":
                    trusted = False
            elif isinstance(node, ast.Expr) and isinstance(node.value, ast.Call):
                func = node.value.func
                if (
                    isinstance(func, ast.Attribute)
                    and isinstance(func.value, ast.Name)
                    and func.value.id == "SENSITIVE_PATHS"
                ):
                    trusted = False
            elif isinstance(node, ast.Delete):
                for target in node.targets:
                    if isinstance(target, ast.Name) and target.id == "SENSITIVE_PATHS":
                        trusted = False
            for field_name in ("body", "orelse"):
                child = getattr(node, field_name, None)
                if isinstance(child, list):
                    scan(child)

    scan(tree.body)
    if not trusted or len(values) != 1:
        return None
    value = values[0]
    if not isinstance(value, (ast.Set, ast.List, ast.Tuple, ast.Call)):
        return None
    if isinstance(value, ast.Call):
        # `set((...))` and similar are fine only when the argument is a literal container.
        if not isinstance(value.func, ast.Name) or value.func.id != "set" or len(value.args) != 1:
            return None
        value = value.args[0]
        if not isinstance(value, (ast.Set, ast.List, ast.Tuple)):
            return None
    entries: set[str] = set()
    for element in value.elts:
        if isinstance(element, ast.Constant) and isinstance(element.value, str):
            entries.add(element.value)
        elif isinstance(element, ast.Name) and element.id in constants:
            entries.add(constants[element.id])
        else:
            return None
    return entries


def approval_probe_targets(source: str) -> list[str]:
    """Every path the probe must cover: the head copy's whole `SENSITIVE_PATHS`."""
    entries = sensitive_entries(source)
    if not entries:
        return []
    narrow = _SELFTEST_PROBE_TARGETS[-1] if _SELFTEST_PROBE_TARGETS else None
    if narrow is not None:
        entries = entries & narrow
    return sorted(entries)


def approval_gate_hole(source: str, root: Path) -> str | None:
    """Why the head copy no longer blocks an unlabelled sensitive change, or None when it does.

    Builds a throwaway repository from HEAD, drops in the head copy of check-docs-manifest.py, and
    probes every path in the head copy's own `SENSITIVE_PATHS`: each is changed once and the copy
    must fail without `docs-approved`. Probing every entry, not a sample, is what catches a
    one-line exemption for any single path (`p != "scripts/pr-body-check.py"`), including the
    checker's own file. One labelled run on the first entry proves the copy still works at all; a
    copy that passes an unlabelled run no longer enforces the label, and one that fails even with
    the label is broken for an unrelated reason and cannot vouch for anything.

    A conditional exemption that fires only for a multi-file change set stays outside even a
    per-entry probe; the PR body says so rather than claiming the probe covers everything.

    This is the one place the head is executed, and deliberately so: a guard disabled behind
    `if False`, a label read from a different name, or an exemption for its own file all look
    correct in the text. It happens in a throwaway repository with the job's read-only token, the
    same code path the docs-manifest job already runs.
    """
    import io
    import tarfile

    entries = sensitive_entries(source)
    if entries is None:
        # approval_gate_findings reports the unreadable set separately.
        return None
    targets = approval_probe_targets(source)
    if not targets:
        return (
            "`SENSITIVE_PATHS` 为空：没有任何路径需要 docs-approved，"
            "审批规则等于停用，等于自己放行自己"
        )
    try:
        archive = subprocess.run(
            ["git", "archive", "HEAD"], capture_output=True, check=True
        ).stdout
    except (OSError, subprocess.CalledProcessError) as exc:
        return f"无法取出当前树来试跑 head 副本：{exc}"

    def probe_shape(fixture: Path, target: str, *, labelled_sanity: bool) -> str | None:
        def git(*args: str) -> str:
            result = subprocess.run(
                ["git", "-c", "user.name=probe",
                 "-c", "user.email=probe@example.invalid",
                 "-c", "commit.gpgsign=false", *args],
                cwd=fixture, capture_output=True, text=True, check=False,
            )
            if result.returncode != 0:
                raise RuntimeError(
                    result.stderr.strip() or "git " + " ".join(args) + " failed")
            return result.stdout

        changed = fixture / target
        # A comment is invisible to the label rule and safe in every text format except JSON,
        # which the manifest is parsed as; there a bare newline is the change.
        probe = "\n" if target.endswith(".json") else "# approval probe\n"
        if changed.is_file():
            changed.write_text(changed.read_text() + probe)
        else:
            changed.parent.mkdir(parents=True, exist_ok=True)
            changed.write_text(probe)
        # Probes stack: the next one is compared against this commit, so only its own file is
        # in the change set and the tree needs no reset between them.
        git("add", "--", target)
        git("commit", "-q", "--no-verify", "-m", "probe")

        def run(labels: str) -> subprocess.CompletedProcess:
            return subprocess.run(
                ["python3", "-I", APPROVAL_FILE, "--base", "HEAD~1", "--labels", labels],
                cwd=fixture, capture_output=True, text=True, check=False,
                timeout=APPROVAL_PROBE_TIMEOUT,
            )

        unlabelled = run("")
        if unlabelled.returncode == 0:
            return (
                f"head 副本在无 `docs-approved` 时放行了敏感改动（{target}）："
                "`SENSITIVE_PATHS` 或读取标签的判定被改宽或失效，等于自己放行自己"
            )
        if labelled_sanity:
            # The label rule is path-generic, so one labelled run proves the copy is not broken
            # outright; a copy that blocks even with the label cannot vouch for anything.
            labelled = run("docs-approved")
            if labelled.returncode != 0:
                tail = (labelled.stdout + labelled.stderr).strip().splitlines()[-3:]
                return (
                    f"head 副本在试跑仓库里带上标签也失败（{target}），"
                    "无法判定它是否仍拦无标签改动：" + "；".join(tail)
                )
        return None

    try:
        import shutil
        import threading
        from concurrent.futures import ThreadPoolExecutor, as_completed

        with tempfile.TemporaryDirectory() as tmp:
            fixture = Path(tmp) / "base"
            fixture.mkdir()
            tarfile.open(fileobj=io.BytesIO(archive)).extractall(fixture)
            (fixture / APPROVAL_FILE).write_text(source)

            def git(args: tuple[str, ...]) -> None:
                subprocess.run(
                    ["git", "-c", "user.name=probe",
                     "-c", "user.email=probe@example.invalid",
                     "-c", "commit.gpgsign=false", *args],
                    cwd=fixture, check=True, capture_output=True,
                )

            git(("init", "-q"))
            git(("add", "-A"))
            git(("commit", "-q", "--no-verify", "-m", "base"))

            # The labelled sanity run reuses the base fixture; every later entry needs only the
            # unlabelled run, which is the rule under test.
            hole = probe_shape(fixture, targets[0], labelled_sanity=True)
            if hole:
                return hole
            rest = targets[1:]

            # Each probe commits in its own copy, so the entries run side by side. A run of the
            # head copy costs about a second, and the rest in series would push the checker's
            # own budget.
            local = threading.local()

            def probe(target: str) -> str | None:
                copy = getattr(local, "dir", None)
                if copy is None:
                    copy = Path(tempfile.mkdtemp(dir=tmp))
                    shutil.copytree(fixture, copy, dirs_exist_ok=True)
                    local.dir = copy
                return probe_shape(copy, target, labelled_sanity=False)

            hole = None
            if rest:
                with ThreadPoolExecutor(max_workers=4) as pool:
                    for future in as_completed(
                            [pool.submit(probe, target) for target in rest]):
                        got = future.result()
                        if got:
                            hole = got
                            break
            if hole:
                return hole
    except (OSError, RuntimeError, tarfile.TarError, subprocess.TimeoutExpired,
            subprocess.CalledProcessError) as exc:
        return f"无法在临时仓库里试跑 head 副本：{exc}"
    return None


def approval_gate_findings(changes: "Changes", after_src: str, root: Path) -> list[str]:
    """Blockers for a PR that edits the file holding the docs-approved path list."""
    findings: list[str] = []
    head_entries = sensitive_entries(after_src)
    if head_entries is None:
        findings.append(
            "`SENSITIVE_PATHS` 的最终集合读不出来（重复赋值、模块级增删，或不是一组字符串）；"
            "审批范围无法核对，保持它是一个直接的集合字面量"
        )
    else:
        before_src = changes.before.get(APPROVAL_FILE)
        base_entries = sensitive_entries(before_src) if before_src else None
        if before_src and base_entries is None:
            findings.append("base 版 `SENSITIVE_PATHS` 读不出来，审批范围无法比较")
        moved = set(changes.origin.values())
        for entry in sorted((base_entries or set()) - head_entries):
            if entry in moved or changes.status.get(entry) == "D":
                continue
            findings.append(
                f"`SENSITIVE_PATHS` 少了 `{entry}`，而该路径仍在仓库里；"
                "不带 docs-approved 就缩小审批范围，等于自己放行自己"
            )
    hole = approval_gate_hole(after_src, root)
    if hole:
        findings.append(hole)
    return findings

VISUAL_SUFFIXES = (".svelte", ".css")

SCREENSHOT_HOSTS = (
    "https://github.com/user-attachments/assets/",
    "https://user-images.githubusercontent.com/",
    "https://private-user-images.githubusercontent.com/",
)

# Release assets are the only GitHub-hosted screenshot a command line can produce:
# `gh release upload` needs no browser session, so the evidence still lives on GitHub.
# Restricted to this repository and to image suffixes, so a link cannot point at another
# repo's asset or at a non-image payload. `?` and `#` are excluded from the tag and file
# names: with either, the URL's path ends at the delimiter and `…/download/#evidence/ui.png`
# is a fragment, not an asset.
IMAGE_EXTENSIONS = (".png", ".jpg", ".jpeg", ".gif", ".webp")

# Set by --selftest so the slug does not depend on the checkout the tests run in.
REPO_OVERRIDE: str | None = None


def github_repo_slug() -> str | None:
    """`owner/repo` of this checkout, lower-cased, or None when it cannot be known."""
    if REPO_OVERRIDE:
        return REPO_OVERRIDE.lower()
    slug = os.environ.get("GITHUB_REPOSITORY", "").strip()
    if slug:
        return slug.lower()
    try:
        url = subprocess.run(
            ["git", "remote", "get-url", "origin"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None
    match = re.search(r"github\.com[:/]([^/]+/[^/]+?)(?:\.git)?/?$", url)
    return match.group(1).lower() if match else None


RELEASE_ASSET = re.compile(
    r"^https://github\.com/([^/\s?#]+)/([^/\s?#]+)/releases/download/([^/\s?#]+)/([^/\s?#]+)$"
)


def release_asset_ok(url: str) -> bool:
    """A release asset in *this* repository whose file name carries an image suffix."""
    match = RELEASE_ASSET.match(url)
    if not match:
        return False
    owner, repo, _tag, name = match.groups()
    slug = github_repo_slug()
    if slug is None or f"{owner}/{repo}".lower() != slug:
        return False
    return name.lower().endswith(IMAGE_EXTENSIONS)

IMAGE_MD = re.compile(r"!\[([^\]]*)\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
IMAGE_HTML = re.compile(r"<img\b[^>]*\bsrc=\"([^\"]+)\"[^>]*>", re.I)
HTML_ALT = re.compile(r"\balt=\"([^\"]*)\"", re.I)

# Any spelling that silences a lint the workspace denies: inner or outer attribute,
# one lint or a list, or a blanket `all` / `warnings`.
WEAK_LINTS = r"(?:unwrap_used|expect_used|dbg_macro|panic|all|warnings)"
# Matched against a file's joined added lines, so a multi-line attribute and stray spaces count.
ALLOW_LINT = re.compile(rf"#!?\s*\[\s*allow\s*\((?:[^()]*\b{WEAK_LINTS}\b[^()]*)\)\s*\]", re.S)
BARE_IGNORE = re.compile(r"#\s*\[\s*ignore\s*\](?!\s*=)")
CFG_ATTR_IGNORE = re.compile(r"#\s*\[\s*cfg_attr\s*\([^)]*\bignore\b")
FOCUSED_TEST = re.compile(
    r"\.\s*(?:only|skip)\s*\(|\b(?:it|test|describe|context)\.\s*todo\s*\("
    r"|\b(?:xit|xdescribe|fdescribe|fit)\s*\(|\bskipIf\s*\("
)
# Removing a #[test] without adding one back is the same as deleting a test file.
TEST_ATTR = re.compile(r"#\[\s*(?:tokio::)?(?:test|rstest)\s*\]")
# A command in the evidence section; prose alone does not count as evidence.
COMMAND_HINT = re.compile(
    r"```|^\s*\$ |\b(?:bash|sh|python3?|cargo|pnpm|npm|node|gh|xcodebuild|swift|rustup|make|git)\b"
    r"|`[^`]*(?:/[^`]*|\s[^`]*)`",
    re.M,
)
UNVERIFIED = re.compile(
    r"(?im)^\s*(?:[-*]\s*)?(?:未验证|unverified|not[ \t]+verified)\s*[:：]\s*(\S.{3,})$"
)
MIN_TEST_CHANGES = 10
MIN_SECTION = 4
# Sections that must say something; contract/security legitimately answer "不涉及".
SUBSTANTIVE_SECTIONS = ("intent", "changes", "evidence")
MIN_ISSUE_REASON = 6
# Focused/skipped tests exist only in JS/TS test runners; Rust `.iter().skip(n)` is not one.
JS_TEST_SUFFIXES = (".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs")
LINT_KEY = re.compile(r"^\s*(unwrap_used|expect_used|panic|dbg_macro)\s*=\s*(.+?)\s*$")


def lint_level(value: str) -> str | None:
    """Return 'deny'/'warn'/'allow' for a lint value, or None for unrelated keys like panic = "abort"."""
    value = value.strip()
    quoted = re.fullmatch(r"\"(deny|warn|allow)\"", value)
    if quoted:
        return quoted.group(1)
    table = re.search(r"level\s*=\s*\"(deny|warn|allow)\"", value)
    if table:
        return table.group(1)
    return None

# `spec/` is the contract directory here, not a test directory: deleting a spec file is not
# deleting a test. Only tests/ dirs and *.test.* / *.spec.* files count.
TEST_PATH = re.compile(r"(^|/)(tests?|__tests__)/|(^|/)[^/]+\.(?:test|spec)\.[a-z0-9]+$")
PLACEHOLDER = re.compile(r"^[<\[（(].*[>\]）)]$")
ALLOW_ATTR_START = re.compile(r"#!?\s*\[\s*allow\s*\(")
# A lint name inside a comment or string argument is documentation, not an allowance.
ATTRIBUTE_NOISE = re.compile(r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"', re.S)


def allowed_weak_lints(text: str) -> Counter[str]:
    """Occurrences of weak lints in complete `#[allow(…)]` attributes.

    Counting occurrences, not per-file membership, catches a new allowance for a
    lint the file already allows elsewhere; comparing two revisions catches a lint
    added inside an attribute whose opening line did not change. Comments and
    string arguments are removed first, so a lint named in prose is not counted.
    """
    allowed: Counter[str] = Counter()
    position = 0
    while match := ALLOW_ATTR_START.search(text, position):
        depth = 1
        index = match.end()
        while index < len(text) and depth:
            depth += {"(": 1, ")": -1}.get(text[index], 0)
            index += 1
        body = ATTRIBUTE_NOISE.sub("", text[match.end():index])
        allowed.update(re.findall(rf"\b{WEAK_LINTS}\b", body))
        position = index
    return allowed


# --- findings ----------------------------------------------------------------


@dataclass
class Report:
    errors: list[str] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)
    notes: list[str] = field(default_factory=list)

    def error(self, message: str) -> None:
        self.errors.append(message)

    def warn(self, message: str) -> None:
        self.warnings.append(message)

    def note(self, message: str) -> None:
        self.notes.append(message)


# --- body parsing ------------------------------------------------------------


def norm_heading(text: str) -> str:
    text = text.strip().lower()
    text = re.sub(r"[*`_]", "", text)
    text = re.sub(r"[（(][^）)]*[）)]", "", text)
    text = text.replace("：", ":")
    text = text.strip(" :")
    return re.sub(r"\s+", "", text)


def strip_comments(text: str) -> str:
    return re.sub(r"<!--.*?-->", "", text, flags=re.S)


def parse_sections(body: str) -> dict[str, str]:
    body = strip_comments(body)
    sections: dict[str, str] = {}
    current: str | None = None
    buffer: list[str] = []

    def flush() -> None:
        if current is None:
            return
        text = "\n".join(buffer).strip()
        # An empty duplicate section must not shadow the real one that follows it.
        if current not in sections or (not meaningful(sections[current]) and meaningful(text)):
            sections[current] = text

    in_fence = False
    for line in body.splitlines():
        if re.match(r"^\s*(?:```|~~~)", line):
            in_fence = not in_fence
            buffer.append(line)
            continue
        heading = None if in_fence else re.match(r"^(#{1,6})\s*(.+?)\s*$", line)
        # `### 脚本` under `## 改动内容` is content, not a new section.
        if heading and len(heading.group(1)) <= 2:
            flush()
            buffer = []
            key = norm_heading(heading.group(2))
            current = next(
                (canon for canon, aliases in SECTION_ALIASES.items() if key in aliases),
                None,
            )
            if current is None:
                current = next(
                    (
                        canon
                        for canon, aliases in SECTION_ALIASES.items()
                        if any(key.startswith(alias) for alias in aliases)
                    ),
                    None,
                )
            continue
        buffer.append(line)
    flush()
    return sections


def meaningful(text: str) -> bool:
    text = re.sub(r"<!--.*?-->", "", text, flags=re.S)
    text = re.sub(r"^\s*[-*]\s*\[[ xX]?\]\s*$", "", text, flags=re.M)
    return bool(re.sub(r"[\s\-*_`>#]+", "", text))


def issue_reason(body: str, sections: dict[str, str]) -> str | None:
    if re.search(r"(?i)\b(?:fix(?:e[sd])?|close[sd]?|resolve[sd]?|refs?)\b\s*:?\s*#\d+", body):
        return None
    if re.search(r"#\d+", sections.get("issue", "")):
        return None
    line = re.search(
        r"(?im)^.*?(?:无[ \t]*issue|no[ \t]+issue)[ \t]*[:：][ \t]*([^\n]+)$", body
    )
    if line:
        reason = re.sub(r"\s", "", line.group(1))
        if len(reason) >= MIN_ISSUE_REASON and not PLACEHOLDER.match(reason):
            return None
    return "缺少关联 Issue：写 `Fixes #N` / `Refs #N`，或 `无 Issue：<至少 6 字的理由>`"


def outside_fences(text: str) -> str:
    """Text with fenced blocks removed: an example in a fence is not the real content."""
    kept: list[str] = []
    last = 0
    for start, end in _fenced_spans(text):
        kept.append(text[last:start])
        last = end
    kept.append(text[last:])
    return "".join(kept)


def screenshot_findings(sections: dict[str, str]) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    warnings: list[str] = []
    ui = sections.get("ui", "")
    if not meaningful(ui):
        return ["前端视觉面有改动，但正文没有 `## UI` 小节或内容为空"], warnings

    visible_ui = outside_fences(ui)
    shots: list[tuple[str, str]] = []
    for alt, url in IMAGE_MD.findall(visible_ui):
        shots.append((alt.strip(), url.strip()))
    for tag in re.findall(r"<img\b[^>]*>", visible_ui, re.I):
        src = re.search(r"\bsrc=\"([^\"]+)\"", tag, re.I)
        alt = HTML_ALT.search(tag)
        if src:
            shots.append((alt.group(1).strip() if alt else "", src.group(1).strip()))

    hosted = [
        s
        for s in shots
        if any(s[1].startswith(h) for h in SCREENSHOT_HOSTS) or release_asset_ok(s[1])
    ]
    if not hosted:
        errors.append(
            "前端视觉面有改动，但 `## UI` 里没有 GitHub 附件截图"
            "（需 `https://github.com/user-attachments/assets/…`"
            " 或本仓 `…/releases/download/<tag>/<image>` 这类链接）"
        )
    uncaptioned = [alt for alt, _ in hosted if len(alt.strip()) < 2]
    if uncaptioned:
        errors.append(
            f"有 {len(uncaptioned)} 张截图没有说明页面：写成 `![页面或组件名](截图链接)`"
        )
    return errors, warnings


def contract_findings(sections: dict[str, str], spec_touched: bool) -> list[str]:
    content = sections.get("contract", "")
    if not meaningful(content):
        # A missing/empty section is already reported by the required-section check.
        return []
    if spec_touched and not re.search(r"spec/[A-Za-z0-9._/-]+\.[A-Za-z0-9]+", content):
        return ["本 PR 改了 `spec/`，但 `## 契约变更` 没有列出任何 `spec/` 路径"]
    return []


# --- diff analysis -----------------------------------------------------------


@dataclass
class Changes:
    status: dict[str, str] = field(default_factory=dict)  # new path -> status
    origin: dict[str, str] = field(default_factory=dict)  # new path -> old path (renames)
    added: dict[str, list[str]] = field(default_factory=dict)
    removed: dict[str, list[str]] = field(default_factory=dict)
    before: dict[str, str] = field(default_factory=dict)  # path -> base file text (Rust only)
    after: dict[str, str] = field(default_factory=dict)  # path -> head file text (Rust only)

    def paths(self) -> list[str]:
        return sorted(self.status)

    def added_lines(self) -> list[tuple[str, str]]:
        return [(path, line) for path, lines in self.added.items() for line in lines]

    def removed_lines(self) -> list[tuple[str, str]]:
        return [(path, line) for path, lines in self.removed.items() for line in lines]


def parse_name_status(text: str) -> tuple[dict[str, str], dict[str, str]]:
    status: dict[str, str] = {}
    origin: dict[str, str] = {}
    for line in text.splitlines():
        if not line.strip():
            continue
        parts = line.split("\t")
        code = parts[0][:1]
        if code in ("R", "C") and len(parts) >= 3:
            status[parts[2]] = code
            origin[parts[2]] = parts[1]
        elif len(parts) >= 2:
            status[parts[1]] = code
    return status, origin


def parse_diff(text: str) -> tuple[dict[str, list[str]], dict[str, list[str]]]:
    added: dict[str, list[str]] = {}
    removed: dict[str, list[str]] = {}
    current: str | None = None
    for line in text.splitlines():
        if line.startswith("diff --git "):
            current = None
        elif line.startswith("+++ "):
            target = line[4:].strip()
            current = None if target == "/dev/null" else re.sub(r"^b/", "", target)
        elif line.startswith("--- ") or line.startswith("@@"):
            continue
        elif current is not None and line.startswith("+"):
            added.setdefault(current, []).append(line[1:])
        elif current is not None and line.startswith("-"):
            removed.setdefault(current, []).append(line[1:])
    return added, removed


def git(*args: str) -> str:
    result = subprocess.run(
        ["git", "-c", "core.quotePath=false", *args],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed: {result.stderr.strip()}")
    return result.stdout


def collect_changes(base: str, head: str) -> Changes:
    # `git diff base...head` compares from the merge base, so the before snapshots
    # must come from the same revision. Reading them from `base` would attribute
    # changes made on the base branch after the fork to this PR.
    try:
        snapshot = git("merge-base", base, head).strip() or base
    except RuntimeError:
        snapshot = base
    status, origin = parse_name_status(git("diff", "--name-status", "-M", f"{base}...{head}"))
    added, removed = parse_diff(git("diff", "-U0", "-M", f"{base}...{head}"))
    before: dict[str, str] = {}
    after: dict[str, str] = {}
    for path, code in status.items():
        # The approval list is text this checker compares, so it keeps both versions like a .rs file.
        if not path.endswith(".rs") and path != APPROVAL_FILE:
            continue
        try:
            after[path] = git("show", f"{head}:{path}")
        except RuntimeError:
            pass
        if code == "A":
            continue
        try:
            before[path] = git("show", f"{snapshot}:{origin.get(path, path)}")
        except RuntimeError:
            pass
    return Changes(
        status=status,
        origin=origin,
        added=added,
        removed=removed,
        before=before,
        after=after,
    )


def is_visual(path: str) -> bool:
    if not path.startswith("apps/desktop/"):
        return False
    return path.endswith(VISUAL_SUFFIXES) or path.endswith("/index.html")


def test_changes_stated(body: str) -> bool:
    for match in re.finditer(
        r"(?im)^[ \t]*(?:[-*][ \t]*)?(?:\*\*)?(?:测试变更|test[ \t]+changes?)"
        r"(?:\*\*)?[ \t]*[:：][ \t]*([^\n]+)$",
        body,
    ):
        value = re.sub(r"\s", "", match.group(1))
        if len(value) >= MIN_TEST_CHANGES and not PLACEHOLDER.match(value):
            return True
    return False


# `Docs touched:` is hand-written and drifts; see docs_touched_findings. Accept the shapes a
# template-driven body actually uses — bold (either side of the colon), a `##` heading, a plain
# line with a colon — with items on the label line or in a list underneath. A bare mention of
# the words in prose is not a label.
DOCS_TOUCHED_LABEL = re.compile(
    r"(?im)^[ \t>]*(?:"
    r"#{1,6}[ \t]*docs[ \t]+touched[ \t]*\*{0,2}[ \t]*[:：]?"
    r"|(?:[-*+][ \t]+)?\*{1,2}[ \t]*docs[ \t]+touched[ \t]*\*{0,2}[ \t]*[:：]?[ \t]*\*{0,2}"
    r"|(?:[-*+][ \t]+)?docs[ \t]+touched[ \t]*[:：]"
    r")[ \t]*(.*)$"
)
DOCS_TOUCHED_ITEM = re.compile(r"^`([^`\n]+)`[ \t]*(?:[（(].*)?[。.]?$")
DOCS_TOUCHED_LIST = re.compile(r"^[ \t]*(?:[-*+]|\d+[.)])[ \t]+`([^`\n]+)`[ \t]*[。.]?$")
DOCS_TOUCHED_BARE = re.compile(r"^[ \t]*`([^`\n]+)`[ \t]*[。.]?$")
DOCS_TOUCHED_HEADING = re.compile(r"^[ \t]*#{1,6}[ \t]")
DOCS_TOUCHED_EMPTY = {"", "无", "none", "n/a", "不涉及", "没有"}


def _fenced_spans(body: str) -> list[tuple[int, int]]:
    """Character ranges inside a fenced block: an example in a fence is not the real label.

    A closing fence repeats the opening character and is at least as long, with nothing after
    it but whitespace (CommonMark). Toggling on any fence line instead would end a ```` block
    at the first ``` example inside it, and that example would then be read as the real list.
    """
    spans: list[tuple[int, int]] = []
    start: int | None = None
    marker = ""
    for line_match in re.finditer(r"(?im)^.*$", body):
        fence = re.match(r"^[ \t]*(`{3,}|~{3,})(.*)$", line_match.group(0))
        if not fence:
            continue
        run, rest = fence.group(1), fence.group(2)
        if start is None:
            start, marker = line_match.start(), run
        elif run[0] == marker[0] and len(run) >= len(marker) and not rest.strip():
            spans.append((start, line_match.end()))
            start, marker = None, ""
    # An unclosed fence is not a fence: treating the rest of the body as an example would let
    # a broken body switch the gate off, which is worse than reading the example as real.
    return spans


def _in_fence(pos: int, spans: list[tuple[int, int]]) -> bool:
    return any(start <= pos < end for start, end in spans)


def _split_items(rest: str) -> list[str]:
    """Split on ``,`` / ``，`` / ``、`` that are outside backticks and parentheses.

    ``Docs touched: `docs/a.md`（未动：`docs/b.md`, `docs/c.md`）`` names one file; splitting
    inside the note would make `docs/c.md` a declaration and block a body that is correct.
    """
    parts: list[str] = []
    buf: list[str] = []
    depth = 0
    in_tick = False
    for ch in rest:
        if ch == "`":
            in_tick = not in_tick
        elif not in_tick:
            if ch in "（(":
                depth += 1
            elif ch in "）)" and depth:
                depth -= 1
            elif ch in ",，、" and depth == 0:
                parts.append("".join(buf))
                buf = []
                continue
        buf.append(ch)
    parts.append("".join(buf))
    return parts


def _docs_touched_none(rest: str) -> bool:
    """True when the label itself says there is nothing to list ("无", "不涉及（未改文档）")."""
    text = re.sub(r"[（(].*$", "", rest).strip().strip("*_ \t").rstrip("。．.,，;；:：")
    # An empty string is not "none": `(`docs/a.md`)` strips to nothing and must still be read.
    return bool(text) and text.lower() in DOCS_TOUCHED_EMPTY


def _looks_like_path(token: str, known: set[str]) -> bool:
    """True for something that can be a file name: `EnableIO` and `v1.2` are neither.

    Only the fallback scanner needs this — items written on the label line are declarations and
    are taken as given. A hard-coded extension list was tried first and missed the extensions
    this repository actually uses (`.wav`, `.jsonl`, `.plist`, `.swift`), so the test is the
    shape instead: a short extension ending in a letter (`v1.2` and `Utt.translatable_at` are
    neither), a name that appears in this diff, a bare file name
    matching a path in the diff, or an all-caps file name such as LICENSE.
    """
    return (
        token in known
        or any(path.endswith("/" + token) for path in known)
        or bool(re.search(r"\.[A-Za-z0-9]*[A-Za-z][A-Za-z0-9]{0,7}$", token))
        or bool(re.fullmatch(r"[A-Z][A-Z0-9_-]*", token))
    )


def _docs_touched_items(lines: list[str], rest: str, known: set[str]) -> tuple[list[str], bool]:
    """Items on the label line, else the plain list directly under it.

    A path followed by a parenthesised note keeps the path and drops the note, so a body may
    write `` `docs/a.md`（`spec/x.md` 未动） `` without the note becoming a phantom entry.
    Anything else on the line is prose, not a path — that is what a false blocker looked like
    before this rule.

    The second value says part of the list could not be read (a table, a sentence with a path
    in it). The caller turns that into a warning: an unreadable list must not look like a clean
    pass, and a path inside prose must not become a blocker either.
    """
    # A list wrapped in one pair of parentheses is still a list: unwrap it and read the items.
    rest = rest.strip()
    if len(rest) >= 2 and rest[0] in "（(" and rest[-1] in "）)" and "`" in rest:
        rest = rest[1:-1].strip()
    if rest and _docs_touched_none(rest):
        # "无" means nothing is listed; a later bare word in the section is not a list item.
        return [], False
    items: list[str] = []
    unreadable = False
    for segment in _split_items(rest):
        segment = segment.strip()
        if not segment:
            continue
        match = DOCS_TOUCHED_ITEM.match(segment)
        if match:
            # Written on the label line: a declaration, not something to guess about.
            items.append(match.group(1))
        elif "`" in segment:
            unreadable = True
    if items:
        return items, unreadable
    for line in lines:
        if DOCS_TOUCHED_HEADING.match(line):
            break
        match = DOCS_TOUCHED_LIST.match(line) or DOCS_TOUCHED_BARE.match(line)
        if match:
            if _looks_like_path(match.group(1), known):
                items.append(match.group(1))
            else:
                unreadable = True
            continue
        if line.strip():
            return items, True
    return items, unreadable


def known_paths(changes: Changes) -> set[str]:
    """Every path the diff mentions: new names and a rename's old name."""
    return set(changes.paths()) | set(changes.origin.values())


@dataclass
class DocsTouched:
    listed: list[str] = field(default_factory=list)
    unparsed: bool = False
    has_label: bool = False


def parse_docs_touched(body: str, changes: Changes) -> DocsTouched:
    """Read every `Docs touched:` list in the body.

    `unparsed` marks a list the reader could not fully understand; `has_label` says a
    readable label exists at all, so a changed doc with no label can be reported as such
    instead of looking like an empty list.
    """
    parsed = DocsTouched()
    known = known_paths(changes)
    fences = _fenced_spans(body)
    labels = [
        match for match in DOCS_TOUCHED_LABEL.finditer(body) if not _in_fence(match.start(), fences)
    ]
    parsed.has_label = bool(labels)
    for match in labels:
        rest = match.group(1)
        items, blocked = _docs_touched_items(body[match.end():].splitlines(), rest, known)
        if blocked or (not items and not (rest.strip() and _docs_touched_none(rest))):
            parsed.unparsed = True
        parsed.listed.extend(items)
    # A mention we could not read is a shape we do not know yet. Warn rather than skip it:
    # silent misses are how this gate would stop working without anyone noticing.
    seen = {match.start() for match in labels}
    for line_match in re.finditer(r"(?im)^.*$", body):
        if line_match.start() in seen or _in_fence(line_match.start(), fences):
            continue
        if re.search(r"(?i)docs[ \t]+touched", line_match.group(0)):
            parsed.unparsed = True
    return parsed


GENERATED_DOC_FILES = frozenset(
    {"THIRD_PARTY_LICENSES.md", "THIRD_PARTY_LICENSES.generated.json", "CHANGELOG.md"}
)


def is_doc_path(path: str) -> bool:
    """A documentation path: `spec/`, `docs/`, any `README.md`, and CONTRIBUTING."""
    return (
        path.startswith("spec/")
        or path.startswith("docs/")
        or path == "CONTRIBUTING.md"
        or path == "README.md"
        or path.endswith("/README.md")
    )


def missing_docs(changes: Changes, listed: list[str]) -> list[str]:
    """Changed documentation paths the list does not name, already formatted for the message.

    A rename counts when either side is named: the body may list the old or the new path.
    A deleted doc still counts — the PR touched it — and keeps a marker so the message says
    so instead of pretending the file is still there.
    """
    named = set(listed)
    missing: list[str] = []
    for path in changes.paths():
        if path in GENERATED_DOC_FILES:
            continue
        status = changes.status.get(path, "")
        old = changes.origin.get(path)
        if not (is_doc_path(path) or (old is not None and is_doc_path(old))):
            continue
        if path in named or (status in ("R", "C") and old in named):
            continue
        name = path if is_doc_path(path) else old
        missing.append(f"`{name}`（已删除）" if status == "D" else f"`{name}`")
    return missing


def docs_touched_completeness(parsed: DocsTouched, changes: Changes) -> list[str]:
    """Warn — never block — when a changed doc is absent from `Docs touched:`.

    The list is hand-written and only the stray direction blocks; a missing entry is a hint
    that the author forgot to update the list, not proof that the PR is wrong.
    """
    missing = missing_docs(changes, parsed.listed)
    if not parsed.has_label:
        if not missing:
            return []
        return [
            "本次 diff 改了文档，但正文没有可读的 `Docs touched` 清单；"
            "请加一行 `Docs touched:` 列出改动的文档"
        ]
    if not missing:
        return []
    return [
        "`Docs touched` 漏了本次 diff 改动的文档："
        + "、".join(missing)
        + "。清单按 merge-base 的三点 diff 生成，请补齐"
    ]


def docs_touched_findings(body: str, changes: Changes) -> tuple[list[str], list[str]]:
    """A `Docs touched:` list may only name files this diff actually changes.

    The list is written by hand, so it drifts: a two-dot diff — or a branch that has not
    merged the base yet — makes files added on the base branch look like changes this PR
    makes, and those land in the list. Checking one way, "every listed path must appear in
    the three-dot diff", catches exactly that.

    Completeness is checked too, but only as a warning: the diff's documentation paths that
    the list omits are named in one line. Generated files and a rename's other side are
    exempt. A label whose list cannot be read at all also warns instead of passing
    silently: a parse that quietly matches nothing would turn this gate off for whoever
    writes the list differently.
    """
    parsed = parse_docs_touched(body, changes)
    listed, unparsed = parsed.listed, parsed.unparsed
    completeness = docs_touched_completeness(parsed, changes)
    if not listed:
        if not unparsed:
            return [], completeness
        return [], [
            "`Docs touched` 解析不出路径：写成行内逗号分隔（`a.md`, `b.md`）或以 `- ` 开头的列表，"
            "否则这条清单不会被校验",
            *completeness,
        ]
    stray = [path for path in dict.fromkeys(listed) if path not in known_paths(changes)]
    warnings: list[str] = []
    if unparsed:
        warnings.append(
            "`Docs touched` 有读不出的项（表格、或句子里夹带的路径）；这些不会被校验，"
            "改写为行内逗号分隔或 `- ` 列表更稳妥"
        )
    warnings.extend(completeness)
    if not stray:
        return [], warnings
    return [
        "`Docs touched` 列了本次 diff 之外的文件："
        + "、".join(f"`{path}`" for path in stray)
        + "。清单按 merge-base 的三点 diff 生成，不要手抄；多出的通常是主干后来新增的文件"
    ], warnings


def gate_findings(changes: Changes, body: str) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    warnings: list[str] = []
    explained = test_changes_stated(body)

    def loosen(message: str) -> None:
        # A loosened gate is allowed when the body says what was loosened and why
        # (pitfalls #26); without that line it blocks.
        (warnings if explained else errors).append(message)

    for path in sorted(changes.added.keys() | changes.removed.keys()):
        added = "\n".join(changes.added.get(path, []))
        removed = "\n".join(changes.removed.get(path, []))
        if path.endswith(".rs"):
            before_text = changes.before.get(path)
            after_text = changes.after.get(path)
            if before_text is not None or after_text is not None:
                newly_allowed = allowed_weak_lints(after_text or "") - allowed_weak_lints(
                    before_text or ""
                )
                if newly_allowed:
                    loosen(
                        f"{path}: 新增 `#[allow(…)]` 放行 lint："
                        + ", ".join(sorted(newly_allowed))
                    )
            else:
                for match in ALLOW_LINT.finditer(added):
                    snippet = " ".join(match.group(0).split())
                    loosen(f"{path}: 新增 `#[allow(…)]` 放行 lint：{snippet}")
            if CFG_ATTR_IGNORE.search(added):
                loosen(f"{path}: 新增 `#[cfg_attr(…, ignore)]`")
            if BARE_IGNORE.search(added):
                loosen(
                    f"{path}: 新增裸 `#[ignore]`；写成 `#[ignore = \"理由\"]` 或在正文写 `测试变更：`"
                )
            removed_tests = len(TEST_ATTR.findall(removed))
            kept = len(TEST_ATTR.findall(added))
            if removed_tests > kept:
                loosen(f"{path}: 删除的 `#[test]` 多于新增（-{removed_tests - kept}）")
        if path.endswith(JS_TEST_SUFFIXES) and TEST_PATH.search(path) and FOCUSED_TEST.search(added):
            loosen(f"{path}: 新增聚焦/跳过测试（`.only` / `.skip` / `todo` / `skipIf`）")

    workspace = Path("Cargo.toml")
    if workspace.exists():
        removed_keys = {
            m.group(1)
            for m in map(LINT_KEY.match, changes.removed.get("Cargo.toml", []))
            if m and lint_level(m.group(2)) == "deny"
        }
        for line in changes.added.get("Cargo.toml", []):
            match = LINT_KEY.match(line)
            if not match:
                continue
            level = lint_level(match.group(2))
            if level is None:
                continue
            if level != "deny":
                loosen(f"Cargo.toml: `{match.group(1)}` 不再 deny：{line.strip()}")
            removed_keys.discard(match.group(1))
        for key in sorted(removed_keys):
            loosen(f"Cargo.toml: `{key}` 的 lint 配置被删除")

    for line in changes.added.get("clippy.toml", []):
        if re.match(r"^\s*allow-[a-z-]+\s*=\s*true\s*$", line):
            loosen(f"clippy.toml: 新增放行 `{line.strip()}`")

    # The label rule runs inside the PR's own copy of check-docs-manifest.py, so a diff that
    # widens it approves itself. The copy is run, not read: a stated reason does not make that a
    # reviewed change, and nothing after the merge can audit a rule that no longer fires.
    after_src = changes.after.get(APPROVAL_FILE)
    if after_src is not None:
        for finding in approval_gate_findings(changes, after_src, Path.cwd()):
            errors.append(f"{APPROVAL_FILE}: {finding}")

    needs_reason = sorted(path for path in changes.status if is_gate_file(path))
    renamed_gates = sorted(
        old
        for new, old in changes.origin.items()
        if is_gate_file(old) and not is_gate_file(new)
    )
    deleted_tests = sorted(
        path
        for path, code in changes.status.items()
        if code == "D" and TEST_PATH.search(path)
    )
    renamed_away = sorted(
        old
        for new, old in changes.origin.items()
        if TEST_PATH.search(old) and not TEST_PATH.search(new)
    )
    if (needs_reason or renamed_gates or deleted_tests or renamed_away) and not explained:
        detail = ", ".join([*needs_reason, *renamed_gates, *deleted_tests, *renamed_away])
        errors.append(
            f"改动了门禁/测试（{detail}），正文缺少 `测试变更：` 行"
            "（写清放开什么、为什么、由哪条测试补上）"
        )

    return errors, warnings


def analyze(body: str, changes: Changes) -> Report:
    report = Report()
    # Template hints live in HTML comments; they must never satisfy a rule.
    body = strip_comments(body)
    sections = parse_sections(body)

    for key in REQUIRED_SECTIONS:
        text = sections.get(key, "")
        if not meaningful(text):
            report.error(f"缺少或为空的小节：`## {SECTION_LABELS[key]}`")
        elif key in SUBSTANTIVE_SECTIONS and len(re.sub(r"\s", "", strip_comments(text))) < MIN_SECTION:
            report.error(f"`## {SECTION_LABELS[key]}` 只有占位内容；写实际内容")

    issue = issue_reason(body, sections)
    if issue:
        report.error(issue)

    evidence = sections.get("evidence", "")
    if meaningful(evidence) and not (COMMAND_HINT.search(evidence) or UNVERIFIED.search(evidence)):
        report.error("`## 测试证据` 里没有可复现的命令；贴命令与结果，或写 `未验证：`/`Unverified:` 加原因")

    spec_touched = any(path.startswith("spec/") for path in changes.paths())
    for problem in contract_findings(sections, spec_touched):
        report.error(problem)

    if any(is_visual(path) and changes.status.get(path) != "D" for path in changes.paths()):
        errors, warnings = screenshot_findings(sections)
        for problem in errors:
            report.error(problem)
        for problem in warnings:
            report.warn(problem)
        report.note("前端视觉面有改动，已要求 GitHub 附件截图")

    gate_errors, gate_warnings = gate_findings(changes, body)
    for problem in gate_errors:
        report.error(problem)
    for problem in gate_warnings:
        report.warn(problem)

    docs_errors, docs_warnings = docs_touched_findings(body, changes)
    for problem in docs_errors:
        report.error(problem)
    for problem in docs_warnings:
        report.warn(problem)

    if not report.errors:
        report.note("正文与 diff 符合模板契约")
    return report


# --- event / output ----------------------------------------------------------


def load_event() -> dict:
    path = os.environ.get("GITHUB_EVENT_PATH")
    if not path or not Path(path).exists():
        raise RuntimeError("GITHUB_EVENT_PATH 未设置；本地请用 --body-file")
    return json.loads(Path(path).read_text(encoding="utf-8"))


def annotations(report: Report) -> str:
    lines = [f"::error title=PR self-check::{error}" for error in report.errors]
    lines += [f"::warning title=PR self-check::{warning}" for warning in report.warnings]
    return "\n".join(lines)


def render(report: Report) -> str:
    lines = ["## PR self-check", ""]
    if report.errors:
        lines.append(f"**{len(report.errors)} blocker(s)**")
        lines.append("")
        for error in report.errors:
            lines.append(f"- ❌ {error}")
    else:
        lines.append("**No blockers.**")
    for warning in report.warnings:
        lines.append(f"- ⚠️ {warning}")
    lines.append("")
    for note in report.notes:
        lines.append(f"- {note}")
    return "\n".join(lines)


def emitted(report: Report) -> int:
    if annotations(report):
        print(annotations(report))
    print(render(report))
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as handle:
            handle.write(render(report) + "\n")
    return 1 if report.errors else 0


# --- selftest ----------------------------------------------------------------

GOOD_BODY = """## 意图

让 PR 正文可校验。

## 关联 Issue

Fixes #42

## 改动内容

加 `scripts/pr-body-check.py` 与 `PR self-check` workflow。

## 测试证据

`python3 -I scripts/pr-body-check.py --selftest` 全绿；`bash scripts/check.sh --full`。

## 契约变更

不涉及。

## 安全与隐私

不涉及密钥、日志与音频外发。

## AI 辅助声明

Claude Code 起草，作者逐条复核。
"""

UI_BODY = GOOD_BODY.replace(
    "## 契约变更",
    "## UI（如适用）\n\n![设置页](https://github.com/user-attachments/assets/abc-123)\n\n## 契约变更",
)


def selftest() -> int:
    failures: list[str] = []

    def case(
        name: str,
        body: str,
        changes: Changes,
        expect_errors: int,
        expect_warnings: int | None = None,
    ) -> None:
        report = analyze(body, changes)
        if len(report.errors) != expect_errors:
            failures.append(
                f"{name}: 期望 {expect_errors} 个 blocker，实际 {len(report.errors)}：{report.errors}"
            )
        if expect_warnings is not None and len(report.warnings) != expect_warnings:
            failures.append(
                f"{name}: 期望 {expect_warnings} 个 warning，实际 {len(report.warnings)}：{report.warnings}"
            )

    explained = GOOD_BODY.replace("## 安全与隐私", "测试变更：放行有说明，并有回归测试。\n\n## 安全与隐私")

    global REPO_OVERRIDE
    REPO_OVERRIDE = "LUX-2026/ptt-interpreter"

    # A non-doc change: documentation completeness must not add warnings to unrelated cases.
    clean = Changes(status={"crates/core/src/lib.rs": "M"})
    case("good body", GOOD_BODY, clean, 0)
    case("untouched template", "## 意图\n\n<!-- hint -->\n\n## 改动内容\n", clean, 8)

    # `Docs touched:` is hand-written and drifts; only a path outside the diff blocks.
    docs_change = Changes(status={"docs/a.md": "M", "README.md": "M"})
    case(
        "docs touched: listed paths are in the diff",
        GOOD_BODY + "\n**Docs touched:** `docs/a.md`\n",
        docs_change,
        0,
    )
    case(
        "docs touched: a path outside the diff blocks",
        GOOD_BODY + "\n**Docs touched:** `docs/a.md`, `docs/from-main.md`\n",
        docs_change,
        1,
    )
    # The shapes a template-driven body really uses must all be read, not silently skipped.
    for name, body in (
        ("plain label", GOOD_BODY + "\nDocs touched: `docs/a.md`, `docs/from-main.md`\n"),
        ("## heading", GOOD_BODY + "\n## Docs touched\n\n- `docs/a.md`\n- `docs/from-main.md`\n"),
        ("loose list", GOOD_BODY + "\n**Docs touched:**\n\n- `docs/a.md`\n- `docs/from-main.md`\n"),
        ("blockquote", GOOD_BODY + "\n> **Docs touched:** `docs/a.md`, `docs/from-main.md`\n"),
    ):
        case(f"docs touched: {name} is parsed", body, docs_change, 1)
    case(
        "docs touched: prose in parentheses is not an item",
        GOOD_BODY + "\n**Docs touched:** `docs/a.md`（`spec/engineering.md` 未动）\n",
        docs_change,
        0,
    )
    case(
        "docs touched: an unreadable list warns instead of passing",
        GOOD_BODY + "\n**Docs touched:** 见下\n",
        docs_change,
        0,
        2,
    )
    case(
        "docs touched: a table is not silently skipped",
        GOOD_BODY + "\n**Docs touched:**\n\n| 文件 |\n| --- |\n| `docs/from-main.md` |\n",
        docs_change,
        0,
        2,
    )
    # Bullets in front of a plain label, and a version/directory that is not a file.
    for marker in ("-", "+", "*"):
        case(
            f"docs touched: '{marker} Docs touched:' is parsed",
            GOOD_BODY + f"\n{marker} Docs touched: `docs/a.md`, `docs/from-main.md`\n",
            docs_change,
            1,
        )
    case(
        "docs touched: a version is not a file",
        GOOD_BODY + "\n**Docs touched:**\n\n`v1.2`\n",
        docs_change,
        0,
        2,
    )
    case(
        "docs touched: a directory is not a file",
        GOOD_BODY + "\n**Docs touched:**\n\n`core/audio`\n",
        docs_change,
        0,
        2,
    )
    # Extensions this repository really uses must still block, on the label line and in a list.
    for name, text in (
        ("bell.wav on the label line", "**Docs touched:** `assets/bell.wav`\n"),
        ("bell.wav in a list", "**Docs touched:**\n\n- `assets/bell.wav`\n"),
        ("Info.plist on the label line", "**Docs touched:** `Info.plist`\n"),
        ("normal.jsonl in a list", "**Docs touched:**\n\n- `crates/link/tests/fixtures/normal.jsonl`\n"),
    ):
        case(f"docs touched: {name} still blocks", GOOD_BODY + "\n" + text, docs_change, 1)
    case(
        "docs touched: a bare file name that is in the diff counts",
        GOOD_BODY + "\n**Docs touched:**\n\n- `Makefile`\n",
        Changes(status={"Makefile": "M"}),
        0,
        0,
    )
    case(
        "docs touched: a mention the parser cannot read warns",
        GOOD_BODY + "\n顺带一提，Docs touched 这一项见上。\n",
        docs_change,
        0,
        2,
    )
    case(
        "docs touched: an example inside a fence is not the label",
        GOOD_BODY + "\n```\nDocs touched: `docs/from-main.md`\n```\n",
        docs_change,
        0,
        1,
    )
    # "无" ends the list: a bare identifier later in the section is prose, not an entry.
    case(
        "docs touched: 无 does not turn a later identifier into an entry",
        GOOD_BODY + "\n**Docs touched:** 无\n\n`EnableIO`\n",
        docs_change,
        0,
        1,
    )
    for name, text in (("无。", "无。"), ("不涉及（未改文档）", "不涉及（未改文档）")):
        case(
            f"docs touched: {name} is read as none",
            GOOD_BODY + f"\n**Docs touched:** {text}\n",
            docs_change,
            0,
            1,
        )
    # A path inside a sentence is not silently dropped, and not a blocker either.
    case(
        "docs touched: a path inside prose warns",
        GOOD_BODY + "\n**Docs touched:** `docs/a.md`, 以及 `docs/from-main.md` 也改了\n",
        docs_change,
        0,
        2,
    )
    # A fence closes only on its own marker and length: a ``` example inside a ```` block is
    # still an example, and a ~~~ block is a fence as much as a ``` one.
    case(
        "docs touched: a ``` example inside a ```` block is still an example",
        GOOD_BODY + "\n````text\n```\nDocs touched: `docs/from-main.md`\n```\n````\n",
        docs_change,
        0,
        1,
    )
    case(
        "docs touched: a ~~~ block is a fence",
        GOOD_BODY + "\n~~~\nDocs touched: `docs/from-main.md`\n~~~\n",
        docs_change,
        0,
        1,
    )
    # Separators inside a parenthesised note do not start a new entry.
    case(
        "docs touched: commas inside a parenthesised note are not separators",
        GOOD_BODY + "\n**Docs touched:** `docs/a.md`（未动：`docs/b.md`, `docs/c.md`）\n",
        docs_change,
        0,
        1,
    )
    # A list wrapped in one pair of parentheses is still a list, and an empty rest is not
    # "none": both used to pass silently, which is the one outcome this check must not have.
    case(
        "docs touched: a parenthesised list still blocks",
        GOOD_BODY + "\n**Docs touched:** (`docs/phantom.md`)\n",
        docs_change,
        1,
        1,
    )
    case(
        "docs touched: a parenthesised rest that reads nothing warns",
        GOOD_BODY + "\n**Docs touched:** (见下)\n",
        docs_change,
        0,
        2,
    )
    # An unclosed fence is not a fence: a broken body must not switch the gate off.
    case(
        "docs touched: an unclosed fence does not hide the label",
        GOOD_BODY + "\n```\n**Docs touched:** `docs/phantom.md`\n",
        docs_change,
        1,
        1,
    )
    # A dotted identifier is not a file name: it warns instead of blocking.
    case(
        "docs touched: a dotted identifier is not a file",
        GOOD_BODY + "\n**Docs touched:**\n\n`Utt.translatable_at`\n",
        docs_change,
        0,
        2,
    )
    renamed = Changes(status={"docs/new.md": "R"}, origin={"docs/new.md": "docs/old.md"})
    case(
        "docs touched: a rename's old name is accepted",
        GOOD_BODY + "\n**Docs touched:** `docs/old.md`\n",
        renamed,
        0,
        0,
    )
    # Completeness is a warning, never a blocker: the list is hand-written and the base moves.
    spec_body = GOOD_BODY.replace("不涉及。", "`spec/ipc.md` 更新说明。")
    case(
        "docs touched: a changed spec missing from the list warns",
        spec_body + "\n**Docs touched:** `docs/a.md`\n",
        Changes(status={"docs/a.md": "M", "spec/ipc.md": "M"}),
        0,
        1,
    )
    case(
        "docs touched: a listed spec does not warn",
        spec_body + "\n**Docs touched:** `docs/a.md`, `spec/ipc.md`\n",
        Changes(status={"docs/a.md": "M", "spec/ipc.md": "M"}),
        0,
        0,
    )
    case(
        "docs touched: a generated license list never warns",
        GOOD_BODY,
        Changes(status={"THIRD_PARTY_LICENSES.md": "M"}),
        0,
        0,
    )
    case(
        "docs touched: a code path does not warn",
        GOOD_BODY,
        Changes(status={"crates/core/src/lib.rs": "M"}),
        0,
        0,
    )
    case(
        "docs touched: no label with a changed spec warns, not errors",
        spec_body,
        Changes(status={"spec/ipc.md": "M"}),
        0,
        1,
    )
    deleted_body = spec_body + "\n**Docs touched:** 无\n"
    case(
        "docs touched: a deleted doc still counts",
        deleted_body,
        Changes(status={"spec/ipc.md": "D"}),
        0,
        1,
    )
    deleted_report = analyze(deleted_body, Changes(status={"spec/ipc.md": "D"}))
    if not any("已删除" in warning for warning in deleted_report.warnings):
        failures.append("docs touched: 删除的文档没有在警告里标注「已删除」")

    visual = Changes(status={"apps/desktop/src/home/Home.svelte": "M"})
    case("visual without screenshot", GOOD_BODY, visual, 1)
    case("visual with screenshot", UI_BODY, visual, 0)

    no_caption = UI_BODY.replace(
        "![设置页](https://github.com/user-attachments/assets/abc-123)",
        "![](https://github.com/user-attachments/assets/abc-123)",
    )
    case("screenshot without caption", no_caption, visual, 1)

    not_github = UI_BODY.replace("https://github.com/user-attachments/assets/abc-123",
                                 "https://example.com/a.png")
    case("screenshot not on GitHub", not_github, visual, 1)

    release_asset = UI_BODY.replace(
        "https://github.com/user-attachments/assets/abc-123",
        "https://github.com/LUX-2026/ptt-interpreter/releases/download/evidence/ui.png",
    )
    case("screenshot as release asset", release_asset, visual, 0)
    release_asset_uncaptioned = release_asset.replace("![设置页]", "![]")
    case("release asset without caption", release_asset_uncaptioned, visual, 1)
    release_page = UI_BODY.replace(
        "https://github.com/user-attachments/assets/abc-123",
        "https://github.com/LUX-2026/ptt-interpreter/releases/tag/evidence",
    )
    case("release page is not an asset link", release_page, visual, 1)
    release_fragment = UI_BODY.replace(
        "https://github.com/user-attachments/assets/abc-123",
        "https://github.com/LUX-2026/ptt-interpreter/releases/download/#evidence/ui.png",
    )
    case("fragment is not a tag and file", release_fragment, visual, 1)
    release_query = UI_BODY.replace(
        "https://github.com/user-attachments/assets/abc-123",
        "https://github.com/LUX-2026/ptt-interpreter/releases/download/?evidence/ui.png",
    )
    case("query is not a tag and file", release_query, visual, 1)
    other_repo = UI_BODY.replace(
        "https://github.com/user-attachments/assets/abc-123",
        "https://github.com/someone-else/anything/releases/download/evidence/ui.png",
    )
    case("release asset from another repo", other_repo, visual, 1)
    non_image = UI_BODY.replace(
        "https://github.com/user-attachments/assets/abc-123",
        "https://github.com/LUX-2026/ptt-interpreter/releases/download/evidence/payload.zip",
    )
    case("release asset is not an image", non_image, visual, 1)

    spec = Changes(status={"spec/ipc.md": "M"})
    case("spec without path", GOOD_BODY, spec, 1)
    case("spec with path", GOOD_BODY.replace("不涉及。", "`spec/ipc.md` 新增 `foo` 命令。"), spec, 0)

    allow = Changes(
        status={"crates/core/src/lib.rs": "M"},
        added={"crates/core/src/lib.rs": ["#[allow(clippy::unwrap_used)]"]},
    )
    case("added allow", GOOD_BODY, allow, 1)
    case("added allow with stated reason", explained, allow, 0, expect_warnings=1)

    ignore = Changes(
        status={"crates/core/tests/a.rs": "M"},
        added={"crates/core/tests/a.rs": ["    #[ignore]"]},
    )
    case("bare ignore", GOOD_BODY, ignore, 1)
    case("bare ignore with stated reason", explained, ignore, 0, expect_warnings=1)
    case(
        "ignore with reason",
        GOOD_BODY,
        Changes(
            status={"crates/core/tests/a.rs": "M"},
            added={"crates/core/tests/a.rs": ['    #[ignore = "flaky on CI"]']},
        ),
        0,
    )

    ci = Changes(status={".github/workflows/ci.yml": "M"})
    case("ci change without reason", GOOD_BODY, ci, 1)
    case(
        "ci change with reason",
        GOOD_BODY.replace("## 安全与隐私", "测试变更：静态组并入脚本套件自检，覆盖新增门禁。\n\n## 安全与隐私"),
        ci,
        0,
    )

    renamed_test_away = Changes(
        status={"crates/core/a.rs": "R100"}, origin={"crates/core/a.rs": "crates/core/tests/a.rs"}
    )
    case("test renamed out of tests/", GOOD_BODY, renamed_test_away, 1)

    deleted = Changes(status={"crates/core/tests/old.rs": "D"})
    case("deleted test", GOOD_BODY, deleted, 1)

    # check-docs-manifest.py is run from the head, so its approval rule is probed with the real
    # file text: a change that still fires must pass, a widened one must block.
    approval_file = "scripts/check-docs-manifest.py"
    real_checker = Path(approval_file).read_text()
    # The production probe covers every entry; here each probe is a whole run of the checker, so
    # the cases below narrow it to the entries they exercise. This assertion keeps the production
    # rule honest.
    probe_targets = approval_probe_targets(real_checker)
    if set(probe_targets) != sensitive_entries(real_checker) or len(probe_targets) < 2:
        raise SystemExit("selftest: approval probe must cover every SENSITIVE_PATHS entry")
    _SELFTEST_PROBE_TARGETS.append({
        ".github/ci-paths.yml",
        "scripts/pr-body-check.py",
        approval_file,
    })
    try:
        case(
            "approval gate untouched",
            explained,
            Changes(status={approval_file: "M"}, after={approval_file: real_checker}),
            0,
            expect_warnings=0,
        )
        case(
            # An empty set leaves nothing to probe, so it is reported as the disabled rule it is.
            "approval gate widened by replacing the set",
            explained,
            Changes(
                status={approval_file: "M"},
                after={approval_file: real_checker.replace(
                    "SENSITIVE_PATHS = {", "SENSITIVE_PATHS = set()\n_UNUSED = {", 1)},
            ),
            1,
            expect_warnings=0,
        )
        case(
            # The probe covers every entry, not a sample: exempting one path is caught.
            "approval gate exempts one sensitive path",
            explained,
            Changes(
                status={approval_file: "M"},
                after={approval_file: real_checker.replace(
                    "        touched = sorted(SENSITIVE_PATHS & changed)",
                    "        touched = sorted(SENSITIVE_PATHS & changed)\n"
                    '        touched = [p for p in touched if p != "scripts/pr-body-check.py"]',
                    1)},
            ),
            1,
            expect_warnings=0,
        )
        case(
            "approval list loses an existing path",
            explained,
            Changes(
                status={approval_file: "M"},
                before={approval_file: real_checker},
                after={approval_file: real_checker.replace("    MANIFEST_PATH,\n", "", 1)},
            ),
            1,
            expect_warnings=0,
        )
        case(
            "approval guard disabled",
            explained,
            Changes(
                status={approval_file: "M"},
                after={approval_file: real_checker.replace(
                    '"docs-approved" not in labels', "False and labels", 1)},
            ),
            1,
            expect_warnings=0,
        )
    finally:
        _SELFTEST_PROBE_TARGETS.pop()

    loosened = Changes(
        status={"Cargo.toml": "M"},
        added={"Cargo.toml": ['unwrap_used = "warn"']},
        removed={"Cargo.toml": ['unwrap_used = "deny"']},
    )
    case("workspace lint loosened", GOOD_BODY, loosened, 1)
    case(
        "panic abort is not a lint",
        GOOD_BODY,
        Changes(
            status={"Cargo.toml": "M"},
            added={"Cargo.toml": ['panic = "abort"']},
        ),
        0,
    )

    clippy_allow = Changes(
        status={"clippy.toml": "M"},
        added={"clippy.toml": ["allow-expect-in-tests = true"]},
    )
    case("clippy.toml allow added", GOOD_BODY, clippy_allow, 2)
    case(
        "clippy.toml change with reason",
        GOOD_BODY.replace(
            "## 安全与隐私", "测试变更：clippy.toml 放行测试内 expect，补充断言用例。\n\n## 安全与隐私"
        ),
        clippy_allow,
        0,
        expect_warnings=1,
    )

    case(
        "focused test",
        GOOD_BODY,
        Changes(
            status={"apps/desktop/src/home/Home.test.ts": "M"},
            added={"apps/desktop/src/home/Home.test.ts": ["it.only('x', () => {})"]},
        ),
        1,
    )
    case(
        "rust iterator skip is not a focused test",
        GOOD_BODY,
        Changes(
            status={"crates/core/tests/a.rs": "M"},
            added={"crates/core/tests/a.rs": ["    rows.iter().skip(1).count();"]},
        ),
        0,
    )

    # Every spelling that silences the same lint must be caught, not just one.
    crate = {"crates/core/src/lib.rs": "M"}
    for name, line in {
        "inner allow attribute": "#![allow(clippy::unwrap_used)]",
        "multi-lint allow": "#[allow(clippy::unwrap_used, clippy::expect_used)]",
        "blanket allow all": "#[allow(clippy::all)]",
        "allow warnings": "#[allow(warnings)]",
        "ignore with trailing comment": "#[ignore] // flaky",
        "cfg_attr ignore": "#[cfg_attr(debug_assertions, ignore)]",
    }.items():
        case(
            name,
            GOOD_BODY,
            Changes(status=crate, added={"crates/core/src/lib.rs": ["    " + line]}),
            1,
        )
    case(
        "todo test",
        GOOD_BODY,
        Changes(
            status={"apps/desktop/src/home/Home.test.ts": "M"},
            added={"apps/desktop/src/home/Home.test.ts": ["it.todo('x')"]},
        ),
        1,
    )
    case(
        "one-character test-change line",
        GOOD_BODY.replace("## 安全与隐私", "测试变更：x\n\n## 安全与隐私"),
        Changes(status={".github/workflows/ci.yml": "M"}),
        1,
    )
    case(
        "one-character section",
        GOOD_BODY.replace("加 `scripts/pr-body-check.py` 与 `PR self-check` workflow。", "x"),
        clean,
        1,
    )
    case(
        "one-character no-issue reason",
        GOOD_BODY.replace("Fixes #42", "无 Issue：x"),
        clean,
        1,
    )
    case(
        "a backticked word is not a command",
        GOOD_BODY.replace(
            "`python3 -I scripts/pr-body-check.py --selftest` 全绿；`bash scripts/check.sh --full`。",
            "`本地全部验证通过`",
        ),
        clean,
        1,
    )
    case(
        "evidence without a command",
        GOOD_BODY.replace(
            "`python3 -I scripts/pr-body-check.py --selftest` 全绿；`bash scripts/check.sh --full`。",
            "本地验证过，没问题。",
        ),
        clean,
        1,
    )

    ui_no_image = UI_BODY.replace(
        "![设置页](https://github.com/user-attachments/assets/abc-123)", "设置页已改。"
    )
    case("visual with empty UI section", ui_no_image, visual, 1)

    # Valid Rust/TS spellings that must still count as a loosened gate.
    for name, lines in {
        "allow with space": ["#![allow (clippy::unwrap_used)]"],
        "multi-line allow": ["#[allow(", "    clippy::unwrap_used,", ")]"],
        "ignore next to another attribute": ["#[ignore] #[should_panic]"],
        "ignore with block comment": ["#[ignore] /* flaky */"],
    }.items():
        case(
            name,
            GOOD_BODY,
            Changes(
                status={"crates/core/src/lib.rs": "M"},
                added={"crates/core/src/lib.rs": lines},
            ),
            1,
        )

    allow_before = "#[allow(\n    clippy::pedantic,\n)]\nfn a() {}\n"
    allow_after = "#[allow(\n    clippy::pedantic,\n    clippy::unwrap_used,\n)]\nfn a() {}\n"
    case(
        "weak lint added inside unchanged allow attribute",
        GOOD_BODY,
        Changes(
            status={"crates/core/src/lib.rs": "M"},
            added={"crates/core/src/lib.rs": ["    clippy::unwrap_used,"]},
            before={"crates/core/src/lib.rs": allow_before},
            after={"crates/core/src/lib.rs": allow_after},
        ),
        1,
    )
    case(
        "pre-existing allow attribute is not re-flagged",
        GOOD_BODY,
        Changes(
            status={"crates/core/src/lib.rs": "M"},
            added={"crates/core/src/lib.rs": ["fn a() {}"]},
            before={"crates/core/src/lib.rs": allow_after},
            after={"crates/core/src/lib.rs": allow_after + "fn b() {}\n"},
        ),
        0,
    )
    test_only_allow = "#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests {}\n"
    case(
        "new allowance for a lint already allowed in another scope",
        GOOD_BODY,
        Changes(
            status={"crates/core/src/lib.rs": "M"},
            added={"crates/core/src/lib.rs": ["#[allow(clippy::unwrap_used)]"]},
            before={"crates/core/src/lib.rs": test_only_allow},
            after={
                "crates/core/src/lib.rs": "#[allow(clippy::unwrap_used)]\nfn rms() {}\n"
                + test_only_allow
            },
        ),
        1,
    )
    commented_allow = "#[allow(/* unwrap_used is intentional */ clippy::unwrap_used)]\nfn a() {}\n"
    case(
        "lint named in a comment is not a new allowance",
        GOOD_BODY,
        Changes(
            status={"crates/core/src/lib.rs": "M"},
            added={"crates/core/src/lib.rs": ["/* unwrap_used is intentional */"]},
            before={"crates/core/src/lib.rs": "#[allow(clippy::unwrap_used)]\nfn a() {}\n"},
            after={"crates/core/src/lib.rs": commented_allow},
        ),
        0,
    )
    for name, line in {
        "skipIf": "it.skipIf(cond)('a', () => {})",
        "xdescribe": "xdescribe('a', () => {})",
    }.items():
        case(
            name,
            GOOD_BODY,
            Changes(
                status={"apps/desktop/src/a.test.ts": "M"},
                added={"apps/desktop/src/a.test.ts": [line]},
            ),
            1,
        )
    case(
        "test attribute removed",
        GOOD_BODY,
        Changes(
            status={"crates/core/src/lib.rs": "M"},
            added={"crates/core/src/lib.rs": ["fn a() {}"]},
            removed={"crates/core/src/lib.rs": ["#[test]", "fn a() {}"]},
        ),
        1,
    )
    case(
        "test attribute removed with no added lines",
        GOOD_BODY,
        Changes(
            status={"crates/core/src/lib.rs": "M"},
            removed={"crates/core/src/lib.rs": ["#[test]", "fn a() {}"]},
        ),
        1,
    )
    case(
        "renamed gate file",
        GOOD_BODY,
        Changes(status={"scripts/checks.sh": "R100"}, origin={"scripts/checks.sh": "scripts/check.sh"}),
        1,
    )
    case(
        "gate script touched",
        GOOD_BODY,
        Changes(status={"scripts/check-contracts.sh": "M"}),
        1,
    )
    for gate in (
        "scripts/gen-bindings.sh",
        "scripts/gen-licenses.sh",
        "scripts/gen-settings-defaults.py",
        "scripts/gen-settings-ranges.py",
        "scripts/e2e.sh",
        "scripts/verify-dmg.sh",
        "scripts/verify-models.sh",
        "scripts/verify-pack-offline.sh",
        "scripts/verify-signing-dr.sh",
        "scripts/mutation-check.sh",
        "scripts/contrast-check.py",
    ):
        case(f"read-only check is a gate: {gate}", GOOD_BODY, Changes(status={gate: "M"}), 1)
    for pure in ("scripts/gen-fixtures.sh", "scripts/gen-icons.sh", "scripts/gen-eval-corpus.sh"):
        case(f"a pure generator is not a gate: {pure}", GOOD_BODY, Changes(status={pure: "M"}), 0)
    for gate in ("scripts/ci-changed-groups.sh", "scripts/pr-body-check.py"):
        case(f"gate selector touched: {gate}", GOOD_BODY, Changes(status={gate: "M"}), 1)
        case(
            f"gate selector touched with reason: {gate}",
            explained,
            Changes(status={gate: "M"}),
            0,
        )
    case(
        "spec deletion is not a test deletion",
        GOOD_BODY.replace("不涉及。", "`spec/ipc.md` 已移除。"),
        Changes(status={"spec/ipc.md": "D"}),
        0,
    )
    case(
        "deleted svelte needs no screenshot",
        GOOD_BODY,
        Changes(status={"apps/desktop/src/Old.svelte": "D"}),
        0,
    )
    case(
        "window entry html is visual",
        GOOD_BODY,
        Changes(status={"apps/desktop/src/windows/main/index.html": "M"}),
        1,
    )
    case(
        "unverified evidence",
        GOOD_BODY.replace(
            "`python3 -I scripts/pr-body-check.py --selftest` 全绿；`bash scripts/check.sh --full`。",
            "未验证：本机没有 macOS 26 SDK，无法启动应用。",
        ),
        clean,
        0,
    )
    case(
        "unverified evidence in english",
        GOOD_BODY.replace(
            "`python3 -I scripts/pr-body-check.py --selftest` 全绿；`bash scripts/check.sh --full`。",
            "Unverified: macOS 26 SDK is not installed, so the app could not be launched.",
        ),
        clean,
        0,
    )
    case(
        "heading only inside a fence",
        GOOD_BODY.replace(
            "## 意图\n\n让 PR 正文可校验。",
            "```\n## 意图\n让 PR 正文可校验。\n```",
        ),
        clean,
        1,
    )
    case(
        "screenshot only inside a fence",
        UI_BODY.replace(
            "![设置页](https://github.com/user-attachments/assets/abc-123)",
            "```\n![设置页](https://github.com/user-attachments/assets/abc-123)\n```",
        ),
        visual,
        1,
    )

    case(
        "subheading stays in its section",
        GOOD_BODY.replace(
            "加 `scripts/pr-body-check.py` 与 `PR self-check` workflow。",
            "### 脚本\n\n加 `scripts/pr-body-check.py` 与 `PR self-check` workflow。",
        ),
        clean,
        0,
    )
    case(
        "heading with a suffix alias",
        GOOD_BODY.replace("## 改动内容", "## 改动内容 - 脚本"),
        clean,
        0,
    )
    case(
        "empty duplicate section does not shadow the real one",
        GOOD_BODY.replace("## 意图", "## 意图\n\n## 意图"),
        clean,
        0,
    )
    case(
        "two-character caption",
        UI_BODY.replace("![设置页]", "![首页]"),
        visual,
        0,
    )

    # The template itself must never pass, even though every heading is present.
    template = Path(".github/PULL_REQUEST_TEMPLATE.md")
    if template.exists() and not analyze(template.read_text(encoding="utf-8"), visual).errors:
        failures.append("repo template: 未填写的模板被判为通过")

    no_issue = GOOD_BODY.replace("Fixes #42", "无 Issue：内部流程改动，无对应工单。")
    case("no issue with reason", no_issue, clean, 0)
    case("no issue without reason", GOOD_BODY.replace("Fixes #42", "无 Issue："), clean, 1)

    # A stale base branch must not turn base-only edits into PR gate loosening:
    # the before snapshot comes from the merge base, the same revision as the diff.
    with tempfile.TemporaryDirectory() as tmp:
        previous = os.getcwd()
        os.chdir(tmp)
        try:
            try:
                git("init", "-q")
                git("config", "user.email", "selftest@example.com")
                git("config", "user.name", "selftest")
                source = Path("a.rs")
                allowed = "#[allow(clippy::unwrap_used)]\nfn a() {}\n"
                source.write_text(allowed, encoding="utf8")
                git("add", "a.rs")
                git("commit", "-qm", "base")
                fork = git("rev-parse", "HEAD").strip()
                source.write_text("fn a() {}\n", encoding="utf8")
                git("commit", "-qam", "base drops the allowance")
                base = git("rev-parse", "HEAD").strip()
                git("checkout", "-q", "-b", "head", fork)
                source.write_text(allowed + "fn b() {}\n", encoding="utf8")
                git("commit", "-qam", "add a function")
                head = git("rev-parse", "HEAD").strip()
            except RuntimeError as exc:
                failures.append(f"merge base: 无法建立临时仓库：{exc}")
            else:
                report = analyze(GOOD_BODY, collect_changes(base, head))
                if report.errors:
                    failures.append(
                        f"merge base: 分叉后 base 删除的放行被误判为 PR 新增：{report.errors}"
                    )
        finally:
            os.chdir(previous)

    if failures:
        for failure in failures:
            print(f"FAIL {failure}", file=sys.stderr)
        return 1
    print("selftest: all cases passed")
    return 0


# --- main --------------------------------------------------------------------


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", help="base SHA (default: the PR's base)")
    parser.add_argument("--head", help="head ref (default: the PR's head)")
    parser.add_argument("--body-file", help="read the PR body from this file")
    parser.add_argument("--selftest", action="store_true")
    args = parser.parse_args(argv)

    if args.selftest:
        return selftest()

    # Local mode: no event, no network — explicit body and revision range.
    if args.body_file and args.base and args.head:
        body = Path(args.body_file).read_text(encoding="utf-8")
        try:
            changes = collect_changes(args.base, args.head)
        except RuntimeError as exc:
            print(f"pr-body-check: {exc}", file=sys.stderr)
            return 2
        return emitted(analyze(body, changes))

    try:
        event = load_event()
    except RuntimeError as exc:
        print(f"pr-body-check: {exc}", file=sys.stderr)
        return 2

    pull = event.get("pull_request")
    if not pull:
        print("pr-body-check: 不是 pull_request 事件，跳过")
        return 0

    author = (pull.get("user") or {}).get("login", "")
    # Identify Dependabot by its verified author, never by branch prefix: any human can name a
    # branch `dependabot/...` and would then skip every body rule.
    if author == "dependabot[bot]":
        print("pr-body-check: Dependabot PR，跳过正文规则")
        return 0

    body = pull.get("body") or ""
    if args.body_file:
        body = Path(args.body_file).read_text(encoding="utf-8")

    base = args.base or (pull.get("base") or {}).get("sha", "")
    head = args.head or (pull.get("head") or {}).get("sha", "")
    if not base or not head:
        print("pr-body-check: 事件缺少 base/head SHA", file=sys.stderr)
        return 2

    try:
        changes = collect_changes(base, head)
    except RuntimeError as exc:
        print(f"pr-body-check: {exc}", file=sys.stderr)
        return 2

    return emitted(analyze(body, changes))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
