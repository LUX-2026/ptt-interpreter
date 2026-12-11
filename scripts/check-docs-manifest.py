#!/usr/bin/env python3
"""产品文档唯一清单门禁。

默认扫描「已跟踪 + 未跟踪但未被忽略」的文件，对照 docs/manifest.json：
清单外文档、条目缺失、pending 提前出现、重复 topic、链接不可达、
相对链接指向不存在的文件、预算越界、
过程路径/文件名、顶层结构越界、适配器缺失或超限、spec 顶层索引缺 purpose、
历史/流水账标题，均为红。

用法：
  python3 scripts/check-docs-manifest.py
  python3 scripts/check-docs-manifest.py --base origin/main --labels "docs-approved"
  python3 scripts/check-docs-manifest.py --history
  python3 scripts/check-docs-manifest.py --self-test

退出码：0 通过；1 红；2 用法错误。
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import os
import posixpath
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
from pathlib import Path

MANIFEST_PATH = "docs/manifest.json"
SENSITIVE_PATHS = {
    MANIFEST_PATH,
    "scripts/check-docs-manifest.py",
    ".github/workflows/docs-manifest.yml",
    # The qa push gate runs the same two checks before a batch pull request exists, so an edit
    # here can silence them for every line that merges into the integration branch.
    ".github/workflows/qa-gates.yml",
    # The change selector decides which CI jobs run, so editing it can silence checks.
    ".github/ci-paths.yml",
    ".github/workflows/ci.yml",
    # The release workflow decides what users download (assets, notes, signing), so an edit there
    # needs the same maintainer approval as the other CI workflows.
    ".github/workflows/release.yml",
    # The PR body gate: the check runs the base commit's copy, so an edit here is what a PR could
    # use to weaken its own review. Editing it needs the maintainer's docs-approved label.
    ".github/workflows/pr-check.yml",
    "scripts/pr-body-check.py",
    # The commit-identity gate: it also runs the base commit's copy, so a PR that widens the
    # allow list would otherwise pass every check and quietly change what every later PR is held
    # to. Editing it needs the maintainer's docs-approved label.
    "scripts/check-commit-identity.py",
    # The nextest profiles hold the test filters, so editing them changes which tests CI runs.
    ".config/nextest.toml",
    "scripts/ci-changed-groups.sh",
    "scripts/check.sh",
}
AUDIENCES = {"users", "contributors", "maintainers"}
TOPIC_RE = re.compile(r"^[a-z][a-z0-9-]*$")
# Release notes must name the DMGs the release workflow actually publishes
# (dist/<pack>/TongChuanXiang-<version>-<pack>-<arch>.dmg). full/lite are build-script aliases, not assets.
RELEASE_FOOTER_PATH = ".github/release-footer.md"
DMG_ASSET_RE = re.compile(r"TongChuanXiang-[^\s`\"'()\[\]]+\.dmg")
DMG_ASSET_SHAPE_RE = re.compile(
    r"^TongChuanXiang-[^/]+-(minimal|recommended)-(universal|aarch64|x86_64)\.dmg$"
)
HEADING_RE = re.compile(r"^\s{0,3}#{1,6}\s+(.*)$")
LINK_RE = re.compile(
    r"(?<!!)\[[^\]]*\]\(\s*<?([^)\s>]+)>?(?:\s+[\"'][^)]*[\"'])?\s*\)"
)
IMAGE_RE = re.compile(
    r"!\[[^\]]*\]\(\s*<?([^)\s>]+)>?(?:\s+[\"'][^)]*[\"'])?\s*\)"
)
REF_DEF_RE = re.compile(r"^\s{0,3}\[([^\]]+)\]:\s*<?([^\s>]+)>?")
REF_USE_RE = re.compile(r"(?<!!)\[[^\]]*\]\[([^\]]+)\]")
IMAGE_REF_USE_RE = re.compile(r"!\[[^\]]*\]\[([^\]]+)\]")


class UsageError(Exception):
    pass


class ManifestError(Exception):
    pass


class Problems:
    def __init__(self) -> None:
        self.items: list[tuple[str, str]] = []

    def add(self, message: str, remedy: str = "") -> None:
        self.items.append((message, remedy))

    def __bool__(self) -> bool:
        return bool(self.items)

    def __len__(self) -> int:
        return len(self.items)


def git(root: Path, *args: str, ok: bool = True) -> bytes:
    proc = subprocess.run(
        ["git", "-C", str(root), "-c", "core.quotepath=false", *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if ok and proc.returncode != 0:
        raise UsageError(
            f"git {' '.join(args)} 失败：{proc.stderr.decode('utf-8', 'replace').strip()}"
        )
    return proc.stdout


def git_ok(root: Path, *args: str) -> bool:
    proc = subprocess.run(
        ["git", "-C", str(root), *args],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return proc.returncode == 0


def has_head(root: Path) -> bool:
    return git_ok(root, "rev-parse", "--verify", "--quiet", "HEAD")


def split_z(raw: bytes) -> list[str]:
    return [os.fsdecode(x) for x in raw.split(b"\0") if x]


def repo_root() -> Path:
    proc = subprocess.run(
        ["git", "rev-parse", "--show-toplevel"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if proc.returncode != 0:
        raise UsageError("当前目录不在 git 仓库内")
    return Path(os.fsdecode(proc.stdout.strip()))


def list_files(root: Path) -> list[str]:
    tracked = split_z(git(root, "ls-files", "-z"))
    others = split_z(git(root, "ls-files", "-z", "--others", "--exclude-standard"))
    return sorted(set(tracked) | set(others))


def read_text(root: Path, rel: str) -> str:
    return (root / rel).read_text(encoding="utf-8", errors="replace")


def line_count(text: str) -> int:
    return len(text.splitlines())


def strip_fences(text: str) -> list[tuple[int, str]]:
    """去掉围栏代码块，返回 (原始行号, 内容)。

    开围栏记录字符与长度；只有同字符、长度不短于开围栏的行才关闭（CommonMark）：
    ```` 块里的 ``` 只是代码内容，不是结束符。
    """
    kept: list[tuple[int, str]] = []
    fence: tuple[str, int] | None = None
    for line_no, line in enumerate(text.splitlines(), 1):
        m = re.match(r"^\s*(`{3,}|~{3,})", line)
        if m:
            marker = m.group(1)
            if fence is None:
                fence = (marker[0], len(marker))
            elif marker[0] == fence[0] and len(marker) >= fence[1]:
                fence = None
            continue
        if fence is None:
            kept.append((line_no, line))
    return kept


def strip_inline_code(line: str) -> str:
    """把行内代码（等长反引号包起来的片段）替换成空格：其中的 `[x](y)` 是示例，不是链接。"""
    return re.sub(r"(?<!`)(`+)(?!`)[\s\S]*?(?<!`)\1(?!`)", " ", line)


def resolve_target(src: str, target: str) -> str | None:
    target = target.strip()
    if not target or target.startswith("#"):
        return None
    if re.match(r"^[A-Za-z][A-Za-z0-9+.-]*:", target):
        return None
    target = urllib.parse.unquote(target.split("#", 1)[0].split("?", 1)[0])
    if not target:
        return None
    if target.startswith("/"):
        rel = target.lstrip("/")
    else:
        rel = posixpath.join(posixpath.dirname(src), target)
    rel = posixpath.normpath(rel)
    if rel == "." or rel.startswith("../") or rel.startswith("/"):
        return None
    return rel


def extract_links(source: str, text: str) -> set[str]:
    lines = [(no, strip_inline_code(line)) for no, line in strip_fences(text)]
    refs: dict[str, str] = {}
    for _, line in lines:
        m = REF_DEF_RE.match(line)
        if m:
            refs[m.group(1).strip().lower()] = m.group(2)
    found: set[str] = set()
    for _, line in lines:
        for m in LINK_RE.finditer(line):
            resolved = resolve_target(source, m.group(1))
            if resolved:
                found.add(resolved)
        for m in IMAGE_RE.finditer(line):
            resolved = resolve_target(source, m.group(1))
            if resolved:
                found.add(resolved)
        for m in REF_USE_RE.finditer(line):
            label = m.group(1).strip().lower()
            if label in refs:
                resolved = resolve_target(source, refs[label])
                if resolved:
                    found.add(resolved)
        for m in IMAGE_REF_USE_RE.finditer(line):
            label = m.group(1).strip().lower()
            if label in refs:
                resolved = resolve_target(source, refs[label])
                if resolved:
                    found.add(resolved)
    return found


def valid_rel_path(path: str) -> bool:
    if not isinstance(path, str) or not path:
        return False
    if path.startswith("/") or "\\" in path or path.startswith("./"):
        return False
    parts = path.split("/")
    if any(p in ("", ".", "..") for p in parts):
        return False
    return True


def is_product_doc(path: str, policy: dict) -> bool:
    if not path.lower().endswith(".md"):
        return False
    if path in set(policy.get("tool_adapters", [])):
        return False
    if path.startswith(("spec/", ".claude/", ".harness/", ".github/", ".cursor/")):
        return False
    return True


def validate_manifest(data: object, root: Path) -> list[str]:
    errors: list[str] = []

    def err(message: str) -> None:
        errors.append(message)

    if not isinstance(data, dict):
        return ["顶层必须是 JSON 对象"]
    required_top = {"schema", "documents", "pending", "agent_roles", "install_paths", "policy", "spec"}
    optional_top = {"allowed_roots"}
    for key in sorted(required_top - set(data)):
        err(f"缺少顶层字段 {key}")
    for key in sorted(set(data) - required_top - optional_top):
        err(f"未知顶层字段 {key}")
    if "allowed_roots" in data:
        roots = data["allowed_roots"]
        if not isinstance(roots, list) or not all(
            isinstance(x, str) and valid_rel_path(x.rstrip("/")) for x in roots
        ):
            err("allowed_roots 必须是仓内相对路径字符串数组")

    if data.get("schema") != 1 or isinstance(data.get("schema"), bool):
        err("schema 必须是数字 1")

    policy = data.get("policy")
    if not isinstance(policy, dict):
        err("policy 必须是对象")
        policy = {}
    policy_keys = {
        "max_documents",
        "max_total_lines",
        "max_spec_files",
        "max_spec_total_lines",
        "max_adapter_lines",
        "adapter_required_mention",
        "allowed_root_files",
        "allowed_top_level_dirs",
        "tool_adapters",
        "install_path_keys",
        "process_path_prefixes",
        "process_path_segments",
        "process_filename_globs",
        "blocked_heading_patterns",
    }
    for key in sorted(policy_keys - set(policy)):
        err(f"policy 缺少字段 {key}")
    for key in sorted(set(policy) - policy_keys):
        err(f"policy 未知字段 {key}")
    for key in (
        "max_documents",
        "max_total_lines",
        "max_spec_files",
        "max_spec_total_lines",
        "max_adapter_lines",
    ):
        value = policy.get(key)
        if not isinstance(value, int) or isinstance(value, bool) or value <= 0:
            err(f"policy.{key} 必须是正整数")
    if not isinstance(policy.get("adapter_required_mention"), str) or not policy.get(
        "adapter_required_mention"
    ):
        err("policy.adapter_required_mention 必须是非空字符串")
    for key in (
        "allowed_root_files",
        "allowed_top_level_dirs",
        "tool_adapters",
        "install_path_keys",
        "process_path_prefixes",
        "process_path_segments",
        "process_filename_globs",
        "blocked_heading_patterns",
    ):
        value = policy.get(key)
        if not isinstance(value, list) or not all(isinstance(x, str) and x for x in value):
            err(f"policy.{key} 必须是非空字符串数组")
    for pattern in policy.get("blocked_heading_patterns", []):
        if isinstance(pattern, str):
            try:
                re.compile(pattern)
            except re.error as exc:
                err(f"policy.blocked_heading_patterns 含非法正则 {pattern!r}：{exc}")

    if not isinstance(data.get("agent_roles"), dict):
        err("agent_roles 必须是对象")
    else:
        required_roles = {
            "repo-rules",
            "state",
            "glossary",
            "requirements",
            "specs",
            "architecture",
            "decisions",
            "adr",
            "open-questions",
            "backlog",
            "traps",
            "frictions",
            "research-notes",
            "review-log",
            "changelog",
            "design",
            "archive",
            "scratch",
        }
        roles = data["agent_roles"]
        for key in sorted(required_roles - set(roles)):
            err(f"agent_roles 缺少角色 {key}")
        for key in sorted(set(roles) - required_roles):
            err(f"agent_roles 未知角色 {key}")
        for key, value in roles.items():
            if value is None:
                continue
            if not isinstance(value, str) or not valid_rel_path(value.rstrip("/")):
                err(f"agent_roles.{key} 必须为 null 或仓内相对路径")
                continue
            target = root / value
            # 过程路径（如 .scratch/）是本地工作区，故意不入库，干净检出中不存在属正常
            if not target.exists() and not value.startswith(tuple(policy.get("process_path_prefixes", []))):
                err(f"agent_roles.{key} 指向的路径不存在：{value}")

    if not isinstance(data.get("install_paths"), dict):
        err("install_paths 必须是对象")
    else:
        allowed_install = set(policy.get("install_path_keys", []))
        for key, value in data["install_paths"].items():
            if key == "issue-tracker":
                err("install_paths 不得设置 issue-tracker：公开仓库使用 GitHub Issues")
            elif key not in allowed_install:
                err(f"install_paths 含未登记键 {key}")
            if not isinstance(value, str) or not value.endswith("/"):
                err(f"install_paths.{key} 必须是以 / 结尾的字符串")

    spec = data.get("spec")
    if not isinstance(spec, dict):
        err("spec 必须是对象")
        spec = {}
    for key in ("scope", "top_level_indexes"):
        if key not in spec:
            err(f"spec 缺少字段 {key}")
    for key in sorted(set(spec) - {"scope", "top_level_indexes"}):
        err(f"spec 未知字段 {key}")
    if spec.get("scope") != "markdown":
        err("spec.scope 必须为 markdown（预算只统计 Markdown 分册）")
    indexes = spec.get("top_level_indexes")
    if not isinstance(indexes, list) or not indexes:
        err("spec.top_level_indexes 必须是非空数组")
    else:
        seen_indexes: set[str] = set()
        for item in indexes:
            if not isinstance(item, dict):
                err(f"spec.top_level_indexes 条目必须是对象：{item!r}")
                continue
            required = {"path", "purpose"}
            for key in sorted(required - set(item)):
                err(f"spec.top_level_indexes 条目缺少字段 {key}")
            for key in sorted(set(item) - required):
                err(f"spec.top_level_indexes 条目含未知字段 {key}")
            path = item.get("path")
            if (
                not isinstance(path, str)
                or not path.startswith("spec/")
                or path.count("/") != 1
                or not path.endswith(".md")
            ):
                err(f"spec 顶层索引必须是 spec/<名>.md：{path!r}")
                continue
            if path in seen_indexes:
                err(f"spec 顶层索引重复：{path}")
            seen_indexes.add(path)
            purpose = item.get("purpose")
            if not isinstance(purpose, str) or not purpose.strip():
                err(f"spec 顶层索引缺少 purpose：{path}")
            if not (root / path).is_file():
                err(f"spec 顶层索引指向的路径不存在：{path}")

    documents = data.get("documents")
    if not isinstance(documents, list) or not documents:
        err("documents 必须是非空数组")
        documents = []
    doc_paths: set[str] = set()
    doc_topics: dict[str, str] = {}
    for index, doc in enumerate(documents):
        where = f"documents[{index}]"
        if not isinstance(doc, dict):
            err(f"{where} 必须是对象")
            continue
        required = {"path", "purpose", "audience", "topics", "linked_from", "max_lines"}
        for key in sorted(required - set(doc)):
            err(f"{where} 缺少字段 {key}")
        for key in sorted(set(doc) - required):
            err(f"{where} 未知字段 {key}")
        path = doc.get("path")
        if not isinstance(path, str) or not valid_rel_path(path) or not path.endswith(".md"):
            err(f"{where}.path 必须是仓内 .md 相对路径")
            continue
        if path in doc_paths:
            err(f"documents 路径重复：{path}")
        doc_paths.add(path)
        if not is_product_doc(path, policy):
            err(f"{where}.path 不属于产品文档范围：{path}")
        purpose = doc.get("purpose")
        if not isinstance(purpose, str) or not purpose.strip():
            err(f"{where}.purpose 必须是非空字符串")
        audience = doc.get("audience")
        if audience not in AUDIENCES:
            err(f"{where}.audience 必须是 users/contributors/maintainers")
        topics = doc.get("topics")
        if not isinstance(topics, list) or not topics:
            err(f"{where}.topics 必须是非空数组")
            topics = []
        seen_topics: set[str] = set()
        for topic in topics:
            if not isinstance(topic, str) or not TOPIC_RE.match(topic):
                err(f"{where}.topics 含非法 topic：{topic!r}（只允许小写字母、数字、连字符）")
                continue
            if topic in seen_topics:
                err(f"{where}.topics 内部重复：{topic}")
            seen_topics.add(topic)
            if topic in doc_topics and doc_topics[topic] != path:
                err(f"topic 重复：{topic} 同时出现在 {doc_topics[topic]} 与 {path}")
            else:
                doc_topics[topic] = path
        linked = doc.get("linked_from")
        if not isinstance(linked, list) or not all(isinstance(x, str) and x for x in linked):
            err(f"{where}.linked_from 必须是字符串数组")
        else:
            for source in linked:
                if not valid_rel_path(source) or not source.endswith(".md"):
                    err(f"{where}.linked_from 含非法来源：{source!r}")
                if source == path:
                    err(f"{where}.linked_from 不能引用自身")
        max_lines = doc.get("max_lines")
        if not isinstance(max_lines, int) or isinstance(max_lines, bool) or max_lines <= 0:
            err(f"{where}.max_lines 必须是正整数")

    pending = data.get("pending")
    if not isinstance(pending, list):
        err("pending 必须是数组")
        pending = []
    pending_paths: set[str] = set()
    for index, item in enumerate(pending):
        where = f"pending[{index}]"
        if not isinstance(item, dict):
            err(f"{where} 必须是对象")
            continue
        required = {"path", "purpose", "audience", "topics", "reason"}
        for key in sorted(required - set(item)):
            err(f"{where} 缺少字段 {key}")
        for key in sorted(set(item) - required):
            err(f"{where} 未知字段 {key}")
        path = item.get("path")
        if not isinstance(path, str) or not valid_rel_path(path) or not path.endswith(".md"):
            err(f"{where}.path 必须是仓内 .md 相对路径")
            continue
        if path in doc_paths or path in pending_paths:
            err(f"pending 路径重复或已收录：{path}")
        pending_paths.add(path)
        if not is_product_doc(path, policy):
            err(f"{where}.path 不属于产品文档范围：{path}")
        if not isinstance(item.get("purpose"), str) or not item["purpose"].strip():
            err(f"{where}.purpose 必须是非空字符串")
        if item.get("audience") not in AUDIENCES:
            err(f"{where}.audience 必须是 users/contributors/maintainers")
        if not isinstance(item.get("reason"), str) or not item["reason"].strip():
            err(f"{where}.reason 必须是非空字符串")
        topics = item.get("topics")
        if not isinstance(topics, list) or not topics:
            err(f"{where}.topics 必须是非空数组")
            topics = []
        seen: set[str] = set()
        for topic in topics:
            if not isinstance(topic, str) or not TOPIC_RE.match(topic):
                err(f"{where}.topics 含非法 topic：{topic!r}")
                continue
            if topic in seen:
                err(f"{where}.topics 内部重复：{topic}")
            seen.add(topic)
            if topic in doc_topics:
                err(f"topic 重复：pending {path} 与 {doc_topics[topic]} 都声明了 {topic}")
            else:
                doc_topics[topic] = path

    return errors


class Checker:
    # 本机入口：只在本机生效、已被 .gitignore 忽略；被 force-add 跟踪就是事故
    LOCAL_ENTRY_NAMES = ("AGENTS.local.md", "CLAUDE.local.md")

    def __init__(self, root: Path, args: argparse.Namespace) -> None:
        self.root = root
        self.args = args
        self.problems = Problems()
        self.notes: list[str] = []
        self.files = list_files(root)
        self.file_set = set(self.files)
        self.manifest = self._load_manifest()
        self.policy = self.manifest["policy"]
        self.spec = self.manifest["spec"]
        self.documents = self.manifest["documents"]
        self.pending = self.manifest["pending"]
        self.doc_paths = {d["path"] for d in self.documents}
        self.pending_paths = {p["path"] for p in self.pending}
        self.links_by_source: dict[str, set[str]] = {}
        self.inbound: dict[str, set[str]] = {}

    def _load_manifest(self) -> dict:
        path = self.root / MANIFEST_PATH
        if not path.is_file():
            raise ManifestError(f"缺少 {MANIFEST_PATH}；先建立唯一清单再运行门禁")
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            raise ManifestError(f"无法读取 {MANIFEST_PATH}：{exc}") from exc
        errors = validate_manifest(data, self.root)
        if errors:
            raise ManifestError("清单结构错误：\n  - " + "\n  - ".join(errors))
        return data

    def run(self) -> int:
        self.check_top_level()
        self.check_process_paths()
        self.check_adapters()
        self.check_documents()
        self.check_release_footer()
        self.check_spec()
        self.check_broken_links()
        if self.args.history:
            self.check_history()
        if self.args.base:
            self.check_base()
        if self.args.labels is not None:
            self.check_labels()
        return self.report()

    def report(self) -> int:
        for note in self.notes:
            print(note)
        if not self.problems:
            doc_lines = sum(
                line_count(read_text(self.root, d["path"]))
                for d in self.documents
                if (self.root / d["path"]).is_file()
            )
            spec_lines = sum(
                line_count(read_text(self.root, path))
                for path in self.files
                if path.startswith("spec/") and path.lower().endswith(".md")
            )
            spec_count = sum(
                1 for path in self.files if path.startswith("spec/") and path.lower().endswith(".md")
            )
            print(
                f"文档清单检查通过：{len(self.documents)} 份文档，{doc_lines} 行；"
                f"spec {spec_count} 份，{spec_lines} 行。"
            )
            return 0
        print(f"文档清单检查失败：{len(self.problems)} 个问题")
        for message, remedy in self.problems.items:
            print(f"- {message}")
            if remedy:
                print(f"  回退：{remedy}")
        print("提示：过程产物的最终去处是 PR 描述或现有文档的一节，不新建台账。")
        return 1

    # --- 顶层结构 ---------------------------------------------------------
    def check_top_level(self) -> None:
        allowed_root = set(self.policy["allowed_root_files"])
        adapters = set(self.policy["tool_adapters"])
        allowed_dirs = set(self.policy["allowed_top_level_dirs"])
        bad_dirs: set[str] = set()
        for path in self.files:
            parts = path.split("/")
            if len(parts) == 1:
                if path.lower().endswith(".md") and path not in allowed_root and path not in adapters:
                    self.problems.add(
                        f"顶层出现未登记的 Markdown：{path}",
                        "并入现有根文档；确需新增时先改 docs/manifest.json 并取得 docs-approved。",
                    )
            else:
                top = parts[0]
                if top.startswith("."):
                    continue
                if top not in allowed_dirs and top not in bad_dirs:
                    bad_dirs.add(top)
                    self.problems.add(
                        f"顶层目录越界：{top}/",
                        "文档放进 docs/ 或代码目录的 README；其他产物不要进仓库。",
                    )

    # --- 过程路径 / 文件名 ------------------------------------------------
    def check_process_paths(self) -> None:
        prefixes = self.policy["process_path_prefixes"]
        segments = set(self.policy["process_path_segments"])
        globs = self.policy["process_filename_globs"]
        for path in self.files:
            if path in self.LOCAL_ENTRY_NAMES:
                self.problems.add(
                    f"本机入口不得入库：{path}",
                    "这两个文件只在本机生效；执行 git rm --cached 保留本地文件，团队内容改正式文档。",
                )
                continue
            hit = next((p for p in prefixes if path.startswith(p)), None)
            if hit:
                self.problems.add(
                    f"过程路径不得入库：{path}（命中 {hit}）",
                    "把有效结论并进现有文档，过程材料留在 PR 描述或外部记录。",
                )
                continue
            parts = path.split("/")
            bad_segment = next((s for s in parts[:-1] if s in segments), None)
            if bad_segment:
                self.problems.add(
                    f"过程目录不得入库：{path}（命中 {bad_segment}/）",
                    "把有效结论并进现有文档，过程材料留在 PR 描述或外部记录。",
                )
                continue
            name = parts[-1]
            bad_glob = next((g for g in globs if fnmatch.fnmatchcase(name, g)), None)
            if bad_glob:
                self.problems.add(
                    f"过程文件名不得入库：{path}（命中 {bad_glob}）",
                    "删除临时稿；需要长期保留的结论并进现有文档。",
                )

    # --- 工具适配器 --------------------------------------------------------
    def check_adapters(self) -> None:
        max_lines = self.policy["max_adapter_lines"]
        mention = self.policy["adapter_required_mention"]
        for adapter in self.policy["tool_adapters"]:
            if adapter not in self.file_set:
                self.problems.add(
                    f"工具适配器缺失：{adapter}",
                    "新建 ≤10 行的入口指针，只指路 AGENTS.md / CONTRIBUTING.md。",
                )
                continue
            text = read_text(self.root, adapter)
            count = line_count(text)
            if count > max_lines:
                self.problems.add(
                    f"工具适配器超 {max_lines} 行：{adapter}（{count} 行）",
                    "删减为入口指针，规则正文留在 AGENTS.md。",
                )
            if mention not in text:
                self.problems.add(
                    f"工具适配器未提 {mention}：{adapter}",
                    "写成「本仓规则唯一真源是根 AGENTS.md；本文件只是入口指针」。",
                )

    # --- 文档清单 ----------------------------------------------------------
    def check_documents(self) -> None:
        total_lines = 0
        for doc in self.documents:
            path = doc["path"]
            if path not in self.file_set:
                self.problems.add(
                    f"清单条目文件缺失：{path}",
                    "补回文件，或从 docs/manifest.json 删除该条并取得 docs-approved。",
                )
                continue
            text = read_text(self.root, path)
            count = line_count(text)
            total_lines += count
            if count > doc["max_lines"]:
                self.problems.add(
                    f"单文档超预算：{path}（{count} > max_lines={doc['max_lines']} 行）",
                    "合并或删减；超出部分留在 PR 描述，不另建文档。",
                )
            self.check_headings(path, text)

        if len(self.documents) > self.policy["max_documents"]:
            self.problems.add(
                f"文档总数超预算：{len(self.documents)} > {self.policy['max_documents']}",
                "合并同主题文档，或先取得 docs-approved 调整预算。",
            )
        if total_lines > self.policy["max_total_lines"]:
            self.problems.add(
                f"文档总行数超预算：{total_lines} > {self.policy['max_total_lines']}",
                "删除流水账与重复解释，把细节留在契约与代码注释。",
            )

        doc_set = self.doc_paths
        pending_set = self.pending_paths
        for path in self.files:
            if not is_product_doc(path, self.policy) or path in doc_set:
                continue
            if path in pending_set:
                self.problems.add(
                    f"pending 文件提前出现：{path}",
                    "同一 PR 内把 pending 条目移入 documents 并补 linked_from / max_lines。",
                )
            else:
                self.problems.add(
                    f"清单外产品文档：{path}",
                    "并入现有文档；确需独立成文时先改 docs/manifest.json 并取得 docs-approved。",
                )

        self.collect_links()
        self.check_links_and_topics()

    def check_broken_links(self) -> None:
        """相对链接必须落在仓库的已跟踪路径上；目录链接要求目录里有已跟踪文件。"""
        for source in sorted(self.links_by_source):
            for target in sorted(self.links_by_source[source]):
                if target in self.file_set:
                    continue
                prefix = target.rstrip("/") + "/"
                if (self.root / target).is_dir() and any(
                    path.startswith(prefix) for path in self.file_set
                ):
                    continue
                self.problems.add(
                    f"相对链接指向不存在的路径：{source} → {target}",
                    "改成真实存在的相对路径（可带 #锚点），或改用完整 https 链接；"
                    "示例请放进行内代码或围栏代码块，不要写成真链接。",
                )

    def collect_links(self) -> None:
        doc_set = self.doc_paths
        for source in self.files:
            if not source.lower().endswith(".md"):
                continue
            if source.startswith((".claude/", ".harness/")):
                continue
            try:
                links = extract_links(source, read_text(self.root, source))
            except OSError:
                continue
            self.links_by_source[source] = links
            for target in links:
                if target in doc_set and source != target:
                    self.inbound.setdefault(target, set()).add(source)

    def check_links_and_topics(self) -> None:
        for doc in self.documents:
            path = doc["path"]
            if path not in self.file_set:
                continue
            for source in doc["linked_from"]:
                if source not in self.file_set:
                    self.problems.add(
                        f"linked_from 来源不存在：{path} ← {source}",
                        "改成真实存在的链接来源，或删掉这条声明。",
                    )
                elif path not in self.links_by_source.get(source, set()):
                    self.problems.add(
                        f"linked_from 声明不实：{path} ← {source} 中没有指向它的 Markdown 链接",
                        "补真实链接，或从 linked_from 删除；不要编造可达性。",
                    )
            is_root = "/" not in path
            if not is_root:
                if not doc["linked_from"]:
                    self.problems.add(
                        f"孤立文档：{path} 的 linked_from 为空，补入链或合并",
                        "从根文档或相关索引加真实 Markdown 链接，并写进 linked_from；否则并入现有文档。",
                    )
                elif not self.inbound.get(path):
                    self.problems.add(
                        f"非根文档没有真实 Markdown 链接可达：{path}",
                        "从相关索引文档加链接，或并入已有文档。",
                    )

    # --- 禁止标题 ----------------------------------------------------------
    def check_headings(self, path: str, text: str) -> None:
        if path.rsplit("/", 1)[-1] == "CHANGELOG.md":
            return
        patterns = [re.compile(p, re.IGNORECASE) for p in self.policy["blocked_heading_patterns"]]
        for line_no, line in strip_fences(text):
            m = HEADING_RE.match(line)
            if not m:
                continue
            title = m.group(1)
            for pattern in patterns:
                if pattern.search(title):
                    self.problems.add(
                        f"文档含禁止的历史/流水账标题：{path}:{line_no}「{title.strip()}」",
                        "历史只进 CHANGELOG.md；过程记录留在 PR 描述，文档只保留最新态。",
                    )
                    break

    # --- spec 预算与索引 ---------------------------------------------------
    def check_release_footer(self) -> None:
        if not (self.root / RELEASE_FOOTER_PATH).is_file():
            return
        text = read_text(self.root, RELEASE_FOOTER_PATH)
        for name in sorted(set(DMG_ASSET_RE.findall(text))):
            if DMG_ASSET_SHAPE_RE.match(name):
                continue
            self.problems.add(
                f"{RELEASE_FOOTER_PATH} 的 DMG 名与实际产物不符：{name}",
                "包名只用 minimal / recommended（full、lite 只是构建脚本的兼容别名），"
                "架构只用 universal / aarch64 / x86_64。",
            )

    def check_spec(self) -> None:
        spec_md = [
            p for p in self.files if p.startswith("spec/") and p.lower().endswith(".md")
        ]
        if len(spec_md) > self.policy["max_spec_files"]:
            self.problems.add(
                f"spec 文件数超预算：{len(spec_md)} > {self.policy['max_spec_files']}",
                "合并分册；契约只留当前有效内容。",
            )
        total = sum(line_count(read_text(self.root, p)) for p in spec_md)
        if total > self.policy["max_spec_total_lines"]:
            self.problems.add(
                f"spec 总行数超预算：{total} > {self.policy['max_spec_total_lines']}",
                "合并分册或删减重复条款，先改预算需 docs-approved。",
            )

        index_paths = [item["path"] for item in self.spec["top_level_indexes"]]
        index_set = set(index_paths)
        for path in index_paths:
            if path not in self.file_set:
                self.problems.add(
                    f"spec 顶层索引缺失：{path}",
                    "补回索引文件，或从 manifest.spec.top_level_indexes 移除并取得 docs-approved。",
                )
        top_level = [p for p in spec_md if p.count("/") == 1]
        for path in top_level:
            if path not in index_set:
                self.problems.add(
                    f"spec 顶层文件未登记为索引或缺少 purpose：{path}",
                    "并入现有索引，或登记到 manifest.spec.top_level_indexes（含 purpose）并取得 docs-approved。",
                )

        linked: set[str] = set()
        for index in index_paths:
            if index in self.file_set:
                linked |= extract_links(index, read_text(self.root, index))
        for path in spec_md:
            if path in index_set:
                continue
            if path not in linked:
                self.problems.add(
                    f"spec 分册未被任一顶层索引链接：{path}",
                    "在对应 spec/<主题>.md 顶部索引加链接，否则并入现有分册。",
                )

    # --- 历史 --------------------------------------------------------------
    def check_history(self) -> None:
        if not has_head(self.root):
            self.notes.append("--history：仓库尚无提交，跳过历史扫描。")
            return
        raw = git(
            self.root,
            "log",
            "--no-renames",
            "--diff-filter=A",
            "--name-only",
            "-z",
            "--pretty=format:",
        )
        added = {os.fsdecode(x) for x in re.split(rb"[\0\n]+", raw) if x}
        for path in sorted(added):
            if not is_product_doc(path, self.policy):
                continue
            if path in self.doc_paths or path in self.pending_paths:
                continue
            self.problems.add(
                f"历史上新增但当前不在清单/允许范围：{path}",
                "内容仍有效就并入现有文档并补清单；已废弃则在 PR 描述说明，不要恢复文件。",
            )

    # --- PR 两步准入 -------------------------------------------------------
    def check_base(self) -> None:
        base = self.args.base
        if not has_head(self.root):
            raise UsageError("仓库尚无提交，--base 无法读取基线清单")
        proc = subprocess.run(
            ["git", "-C", str(self.root), "show", f"{base}:{MANIFEST_PATH}"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        if proc.returncode != 0:
            self.problems.add(
                f"基线 {base} 缺少 {MANIFEST_PATH}",
                "本 PR 只引入清单与门禁；新增文档从下一 PR 起按两步准入（先 pending，再建文件）。",
            )
            return
        try:
            baseline = json.loads(proc.stdout.decode("utf-8"))
            baseline_paths = {
                d["path"] for d in baseline.get("documents", []) if isinstance(d, dict) and "path" in d
            }
            baseline_paths |= {
                p["path"] for p in baseline.get("pending", []) if isinstance(p, dict) and "path" in p
            }
        except (json.JSONDecodeError, UnicodeDecodeError, TypeError):
            self.problems.add(
                f"基线 {base} 的 {MANIFEST_PATH} 无法解析",
                "先修复基线清单；本 PR 不要继续新增文档。",
            )
            return

        for path in sorted(self.added_files_vs_base(base)):
            if not is_product_doc(path, self.policy):
                continue
            if path not in baseline_paths:
                self.problems.add(
                    f"--base 未授权新增：{path} 不在基线 documents/pending 中",
                    "先合并 pending 条目（两步准入），或把内容并入现有文档；本次不要新建文件。",
                )

    def added_files_vs_base(self, base: str) -> set[str]:
        paths: set[str] = set()
        paths |= set(
            split_z(
                git(self.root, "diff", "--name-only", "-z", "--diff-filter=A", f"{base}...HEAD")
            )
        )
        if has_head(self.root):
            paths |= set(
                split_z(
                    git(self.root, "diff", "--cached", "--name-only", "-z", "--diff-filter=A", "HEAD")
                )
            )
        paths |= set(split_z(git(self.root, "ls-files", "-z", "--others", "--exclude-standard")))
        return paths

    def check_labels(self) -> None:
        labels = {item.strip() for item in (self.args.labels or "").split(",") if item.strip()}
        changed = self.changed_files_for_labels()
        touched = sorted(SENSITIVE_PATHS & changed)
        if touched and "docs-approved" not in labels:
            self.problems.add(
                "清单/门禁/CI 有改动但缺少 docs-approved 标签："
                + ", ".join(touched),
                "由维护者加 docs-approved 标签后重跑；不要在无审批时改门禁。",
            )

    def changed_files_for_labels(self) -> set[str]:
        paths: set[str] = set()
        # --no-renames: a rename is reported as delete+add, so a gate file moved out of
        # SENSITIVE_PATHS still shows up under its original path.
        if has_head(self.root):
            paths |= set(split_z(git(self.root, "diff", "--no-renames", "--name-only", "-z", "HEAD")))
            paths |= set(
                split_z(git(self.root, "diff", "--no-renames", "--cached", "--name-only", "-z", "HEAD"))
            )
            if self.args.base:
                paths |= set(
                    split_z(
                        git(
                            self.root,
                            "diff",
                            "--no-renames",
                            "--name-only",
                            "-z",
                            f"{self.args.base}...HEAD",
                        )
                    )
                )
        paths |= set(split_z(git(self.root, "ls-files", "-z", "--others", "--exclude-standard")))
        return paths


# ---------------------------------------------------------------------------
# 自测
# ---------------------------------------------------------------------------


def _st_write(root: Path, rel: str, text: str) -> None:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def _st_git(root: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-C", str(root), *args],
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )


def _st_doc(path: str, topic: str, linked_from: list[str], max_lines: int = 10) -> dict:
    return {
        "path": path,
        "purpose": "自测用文档。",
        "audience": "contributors",
        "topics": [topic],
        "linked_from": linked_from,
        "max_lines": max_lines,
    }


def _st_manifest(documents: list[dict], pending: list[dict] | None = None) -> dict:
    roles = {
        key: None
        for key in (
            "repo-rules",
            "state",
            "glossary",
            "requirements",
            "specs",
            "architecture",
            "decisions",
            "adr",
            "open-questions",
            "backlog",
            "traps",
            "frictions",
            "research-notes",
            "review-log",
            "changelog",
            "design",
            "archive",
            "scratch",
        )
    }
    roles.update(
        {
            "requirements": "docs/one.md",
            "specs": "spec/",
            "architecture": "docs/one.md",
            "traps": "docs/one.md",
            "design": "docs/one.md",
            "changelog": "README.md",
        }
    )
    return {
        "schema": 1,
        "documents": documents,
        "pending": pending or [],
        "agent_roles": roles,
        "install_paths": {"harness-dir": ".harness/"},
        "policy": {
            "max_documents": 10,
            "max_total_lines": 200,
            "max_spec_files": 5,
            "max_spec_total_lines": 50,
            "max_adapter_lines": 10,
            "adapter_required_mention": "AGENTS.md",
            "allowed_root_files": ["README.md", "AGENTS.md", "CONTRIBUTING.md"],
            "allowed_top_level_dirs": ["docs", "spec"],
            "tool_adapters": [
                "CLAUDE.md",
                "GEMINI.md",
                ".cursor/rules/agents.mdc",
                ".github/copilot-instructions.md",
            ],
            "install_path_keys": ["harness-dir", "personal-dir"],
            "process_path_prefixes": [
                ".scratch/",
                "docs/agents/",
                "docs/product/",
                "docs/adr/",
                "docs/archive/",
                "docs/backlog/",
                "docs/design/specs/",
                "docs/design/frames/",
                "docs/design/handoff/",
            ],
            "process_path_segments": [
                "research-notes",
                "test-plans",
                "future-topics",
                "plans",
                "notes",
                "drafts",
                "tickets",
                "issues",
                "decisions",
                "rfc",
                "reviews",
                "audits",
                "meetings",
                "tmp",
                "wip",
            ],
            "process_filename_globs": [
                "TODO*",
                "NOTES*",
                "PLAN*",
                "DRAFT*",
                "WIP*",
                "SCRATCH*",
                "manual-acceptance*",
                "*.draft.md",
                "*.tmp",
                "*.bak",
                "*.orig",
                "*.rej",
                "*.log",
                "*.pid",
            ],
            "blocked_heading_patterns": [
                "更新记录",
                "修订记录",
                "修订历史",
                "变更历史",
                "变更记录",
                "版本历史",
                "历史记录",
                "流水账",
                "工作日志",
                "工作记录",
                "进度记录",
                "会议记录",
                "待办",
                "计划",
                "路线图",
                "(?i)\\bchangelog\\b",
                "(?i)\\brelease notes?\\b",
                "(?i)\\bhistory\\b",
                "(?i)\\bworklog\\b",
                "(?i)\\bnotes?\\b",
                "(?i)\\btodo\\b",
                "(?i)\\broadmap\\b",
                "(?i)\\bplan\\b",
            ],
        },
        "spec": {
            "scope": "markdown",
            "top_level_indexes": [
                {"path": "spec/index.md", "purpose": "自测用 spec 索引。"}
            ],
        },
    }


def _st_build(root: Path, pending: list[dict] | None = None, commit: bool = True) -> None:
    documents = [
        _st_doc("README.md", "overview", [], 20),
        _st_doc("AGENTS.md", "agent-entry", [], 10),
        _st_doc("CONTRIBUTING.md", "contributing", [], 10),
        _st_doc("docs/one.md", "fixture-topic", ["README.md"], 10),
    ]
    manifest = _st_manifest(documents, pending)
    _st_write(root, "README.md", "# Fixture\n\n[one](docs/one.md)\n")
    _st_write(root, "AGENTS.md", "# AGENTS\n\n入口。\n")
    _st_write(root, "CONTRIBUTING.md", "# CONTRIBUTING\n\n贡献。\n")
    _st_write(root, "docs/one.md", "# One\n\n内容。\n")
    _st_write(root, "CLAUDE.md", "本仓规则唯一真源是根 AGENTS.md。\n")
    _st_write(root, "GEMINI.md", "本仓规则唯一真源是根 AGENTS.md。\n")
    _st_write(root, ".cursor/rules/agents.mdc", "本仓规则唯一真源是根 AGENTS.md。\n")
    _st_write(root, ".github/copilot-instructions.md", "本仓规则唯一真源是根 AGENTS.md。\n")
    _st_write(root, "spec/index.md", "# Spec\n\n[one](topic/one.md)\n")
    _st_write(root, "spec/topic/one.md", "# One\n\n条款。\n")
    _st_write(root, "docs/manifest.json", json.dumps(manifest, ensure_ascii=False, indent=2) + "\n")
    _st_git(root, "init", "-q")
    _st_git(root, "config", "user.email", "selftest@example.invalid")
    _st_git(root, "config", "user.name", "selftest")
    _st_git(root, "config", "commit.gpgsign", "false")
    if commit:
        _st_git(root, "add", ".")
        _st_git(root, "commit", "-q", "-m", "selftest fixture")


def _st_run(root: Path, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, os.path.abspath(__file__), *args],
        cwd=str(root),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=120,
    )


def _st_check(name: str, proc: subprocess.CompletedProcess, expected_code: int, needle: str) -> bool:
    combined = proc.stdout + proc.stderr
    ok = proc.returncode == expected_code and needle in combined
    if ok:
        print(f"PASS {name}")
        return True
    print(f"FAIL {name}：退出码 {proc.returncode}（期望 {expected_code}），未找到 {needle!r}")
    print(combined.strip()[:1200])
    return False


def run_self_test() -> int:
    if shutil.which("git") is None:
        print("FAIL 自测需要 git 可执行文件")
        return 1
    parent = Path(tempfile.mkdtemp(prefix="docs-manifest-selftest-"))
    results: list[bool] = []
    try:
        # 1. 干净仓绿
        root = parent / "clean"
        _st_build(root)
        results.append(_st_check("干净仓绿", _st_run(root), 0, "检查通过"))

        # 2. 清单外文档红
        root = parent / "unlisted"
        _st_build(root)
        _st_write(root, "docs/extra.md", "# Extra\n")
        results.append(_st_check("清单外文档红", _st_run(root), 1, "清单外产品文档"))

        # 3. pending 文件提前出现红
        root = parent / "pending-early"
        _st_build(
            root,
            pending=[
                {
                    "path": "docs/new.md",
                    "purpose": "预留文档。",
                    "audience": "contributors",
                    "topics": ["reserved-topic"],
                    "reason": "两步准入。",
                }
            ],
        )
        _st_write(root, "docs/new.md", "# New\n")
        results.append(_st_check("pending 文件提前出现红", _st_run(root), 1, "pending 文件提前出现"))

        # 4. 无链接红
        root = parent / "no-link"
        _st_build(root)
        _st_write(root, "README.md", "# Fixture\n\n[agents](AGENTS.md)\n")
        results.append(_st_check("非根文档无链接红", _st_run(root), 1, "链接"))

        # 4b. 相对链接指向不存在的文件红
        root = parent / "broken-link"
        _st_build(root)
        _st_write(root, "docs/one.md", "# One\n\n内容。\n\n[missing](missing.md)\n")
        results.append(_st_check("相对链接失效红", _st_run(root), 1, "不存在的路径"))

        # 4c. 图片目标不存在同样红
        root = parent / "broken-image"
        _st_build(root)
        _st_write(root, "README.md", "# Fixture\n\n[one](docs/one.md)\n\n![pic](missing.png)\n")
        results.append(_st_check("图片目标不存在红", _st_run(root), 1, "不存在的路径"))

        # 4d. 行内代码里的示例链接不算链接
        root = parent / "inline-code"
        _st_build(root)
        _st_write(root, "CONTRIBUTING.md", "# CONTRIBUTING\n\n写 `![页面名](…)` 占位。\n")
        results.append(_st_check("行内代码示例链接不算失效", _st_run(root), 0, "检查通过"))

        # 4e. 多反引号行内代码同样不算链接
        root = parent / "multi-backtick"
        _st_build(root)
        _st_write(root, "CONTRIBUTING.md", "# CONTRIBUTING\n\n示例：``[x](missing.md)`` 占位。\n")
        results.append(_st_check("多反引号示例链接不算失效", _st_run(root), 0, "检查通过"))

        # 4f. 更短的围栏不能关闭更长的围栏
        root = parent / "fence-length"
        _st_build(root)
        _st_write(
            root,
            "CONTRIBUTING.md",
            "# CONTRIBUTING\n\n````\n```\n[x](missing.md)\n```\n````\n",
        )
        results.append(_st_check("四反引号块内的三反引号不提前闭合", _st_run(root), 0, "检查通过"))

        # 4g. 引用式图片目标同样受检
        root = parent / "image-ref"
        _st_build(root)
        _st_write(
            root,
            "README.md",
            "# Fixture\n\n[one](docs/one.md)\n\n![pic][asset]\n\n[asset]: missing.png\n",
        )
        results.append(_st_check("引用式图片目标不存在红", _st_run(root), 1, "不存在的路径"))

        # 5. 非根文档 linked_from 为空红（即使有实际入链）
        root = parent / "isolated"
        _st_build(root)
        manifest = json.loads((root / "docs/manifest.json").read_text(encoding="utf-8"))
        manifest["documents"][3]["linked_from"] = []
        (root / "docs/manifest.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        results.append(_st_check("非根文档 linked_from 为空红", _st_run(root), 1, "孤立文档"))

        # 6. 重复 topic 红
        root = parent / "dup-topic"
        _st_build(root)
        _st_write(root, "docs/two.md", "# Two\n")
        _st_write(root, "README.md", "# Fixture\n\n[one](docs/one.md)\n[two](docs/two.md)\n")
        manifest = json.loads((root / "docs/manifest.json").read_text(encoding="utf-8"))
        manifest["documents"].append(_st_doc("docs/two.md", "fixture-topic", ["README.md"]))
        (root / "docs/manifest.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        results.append(_st_check("重复 topic 红", _st_run(root), 1, "topic"))

        # 7. 超预算红
        root = parent / "over-budget"
        _st_build(root)
        manifest = json.loads((root / "docs/manifest.json").read_text(encoding="utf-8"))
        manifest["documents"][3]["max_lines"] = 1
        (root / "docs/manifest.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        results.append(_st_check("单文档超预算红", _st_run(root), 1, "max_lines"))

        # 8. 过程路径红
        root = parent / "process"
        _st_build(root)
        _st_write(root, "docs/plans/x.md", "# X\n")
        results.append(_st_check("过程路径红", _st_run(root), 1, "过程"))

        # 9. --base 未授权新增红
        root = parent / "base-new"
        _st_build(root)
        _st_write(root, "docs/new2.md", "# New2\n")
        _st_write(root, "README.md", "# Fixture\n\n[one](docs/one.md)\n[new2](docs/new2.md)\n")
        manifest = json.loads((root / "docs/manifest.json").read_text(encoding="utf-8"))
        manifest["documents"].append(_st_doc("docs/new2.md", "new-two-topic", ["README.md"]))
        (root / "docs/manifest.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        results.append(_st_check("--base 未授权新增红", _st_run(root, "--base", "HEAD"), 1, "未授权新增"))

        # 10. 缺 docs-approved 标签红
        root = parent / "labels"
        _st_build(root)
        manifest = json.loads((root / "docs/manifest.json").read_text(encoding="utf-8"))
        manifest["policy"]["max_documents"] = 11
        (root / "docs/manifest.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        results.append(
            _st_check(
                "缺 docs-approved 标签红",
                _st_run(root, "--base", "HEAD", "--labels", ""),
                1,
                "docs-approved",
            )
        )

        # 10b. 门禁文件被重命名移出 SENSITIVE_PATHS，仍要 docs-approved。
        # 文件要足够大，git 才会把它判成重命名（小文件按内容相似度算不出来）。
        root = parent / "rename"
        _st_build(root)
        gate = "#!/bin/sh\n" + "".join(f"echo step-{i}\n" for i in range(40))
        _st_write(root, "scripts/check.sh", gate)
        _st_git(root, "add", "scripts/check.sh")
        _st_git(root, "commit", "-q", "-m", "selftest: add a gate script")
        _st_git(root, "mv", "scripts/check.sh", "scripts/gate-moved.sh")
        _st_write(root, "scripts/gate-moved.sh", gate + "echo moved-out-of-sensitive-paths\n")
        _st_git(root, "add", "scripts/gate-moved.sh")
        _st_git(root, "commit", "-q", "-m", "selftest: move the gate script")
        results.append(
            _st_check(
                "门禁文件重命名移出仍需 docs-approved",
                _st_run(root, "--base", "HEAD~1", "--labels", ""),
                1,
                "docs-approved",
            )
        )

        # 11. 按流程新增绿：基线先有 pending，本 PR 建文件并移入 documents
        root = parent / "flow"
        pending = {
            "path": "docs/new.md",
            "purpose": "新文档。",
            "audience": "contributors",
            "topics": ["new-doc-topic"],
            "reason": "两步准入：先登记 pending。",
        }
        _st_build(root, pending=[pending])
        _st_write(root, "docs/new.md", "# New\n\n内容。\n")
        _st_write(root, "README.md", "# Fixture\n\n[one](docs/one.md)\n[new](docs/new.md)\n")
        manifest = json.loads((root / "docs/manifest.json").read_text(encoding="utf-8"))
        manifest["pending"] = []
        manifest["documents"].append(_st_doc("docs/new.md", "new-doc-topic", ["README.md"]))
        (root / "docs/manifest.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        results.append(
            _st_check(
                "按流程新增绿",
                _st_run(root, "--base", "HEAD", "--labels", "docs-approved"),
                0,
                "检查通过",
            )
        )

        # 12. --history 在干净历史仓绿
        root = parent / "history"
        _st_build(root)
        results.append(_st_check("--history 干净历史绿", _st_run(root, "--history"), 0, "检查通过"))

        # 13. 历史遗留文档红
        root = parent / "history-bad"
        _st_build(root)
        _st_write(root, "docs/old.md", "# Old\n")
        _st_git(root, "add", "docs/old.md")
        _st_git(root, "commit", "-q", "-m", "old doc")
        results.append(
            _st_check("历史遗留文档红", _st_run(root, "--history"), 1, "历史上新增")
        )

        # 14. 无提交时 --history 跳过且绿
        root = parent / "no-commit"
        _st_build(root, commit=False)
        results.append(
            _st_check("无提交 --history 跳过", _st_run(root, "--history"), 0, "尚无提交")
        )

        # 15. spec 顶层索引缺 purpose 红
        root = parent / "spec-no-purpose"
        _st_build(root)
        manifest = json.loads((root / "docs/manifest.json").read_text(encoding="utf-8"))
        manifest["spec"]["top_level_indexes"][0].pop("purpose")
        (root / "docs/manifest.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        results.append(
            _st_check("spec 顶层索引缺 purpose 红", _st_run(root), 1, "缺少 purpose")
        )

        # 16. spec 顶层索引指向不存在文件红
        root = parent / "spec-ghost"
        _st_build(root)
        manifest = json.loads((root / "docs/manifest.json").read_text(encoding="utf-8"))
        manifest["spec"]["top_level_indexes"].append(
            {"path": "spec/ghost.md", "purpose": "不存在的索引。"}
        )
        (root / "docs/manifest.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        results.append(
            _st_check("spec 顶层索引路径不存在红", _st_run(root), 1, "不存在")
        )
    finally:
        shutil.rmtree(parent, ignore_errors=True)

    passed = sum(1 for ok in results if ok)
    print(f"自测结果：{passed}/{len(results)} PASS")
    return 0 if passed == len(results) else 1


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        description="产品文档唯一清单门禁（scripts/check-docs-manifest.py）"
    )
    parser.add_argument("--base", help="PR 基线 ref；新增文档必须已在基线清单的 documents/pending 中")
    parser.add_argument(
        "--labels",
        help="PR 标签逗号分隔；清单/门禁/CI 改动时必须有 docs-approved",
    )
    parser.add_argument("--history", action="store_true", help="扫描 git 历史新增的文档")
    parser.add_argument("--self-test", action="store_true", help="在临时 git 仓跑正反例")
    args = parser.parse_args(argv)

    if args.self_test:
        return run_self_test()

    try:
        root = repo_root()
        checker = Checker(root, args)
        return checker.run()
    except UsageError as exc:
        print(f"用法错误：{exc}", file=sys.stderr)
        return 2
    except ManifestError as exc:
        print(f"文档清单检查失败：{exc}")
        print("回退：修复 docs/manifest.json 的结构/主题冲突，或把内容并进现有文档。")
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
