#!/usr/bin/env python3
"""Health check for the script layer: syntax, orphan gates and offline selftests.

- Every `.sh` under `scripts/` goes through `bash -n`; every `.py` is parsed (no `__pycache__`).
- Every `check-*.sh` / `check-*.py` / `scripts/py/check_*.py` must be referenced by another file
  (called, or named in a doc), otherwise it is an orphan gate nobody runs.
- A script called with a check flag (`--check*` / `--selftest`) from the CI workflows, `check.sh`
  or `check-contracts.sh` must match a `GATE_PATTERNS` entry in `pr-body-check.py`, because
  changing it can loosen a decision. Judged by call site, not by what the script implements: a
  `--check` nobody calls is not a gate.
- `--selftest` runs the offline selftests of those gate scripts, which need no network and no
  cargo/pnpm, so a gate that cannot go red is caught. The static group (`check.sh` and CI) passes
  it, so the selftests are themselves a gate; about 10 s in CI and up to about 30 s on a laptop.

Usage: python3 -I scripts/check-scripts.py [--selftest]
Exit code: 0 pass; 1 failures; 2 usage error.
"""
import ast
import importlib.util
import os
import re
import shutil
import subprocess
import time
import sys
import tempfile
from pathlib import Path

SKIP_DIRS = {".git", ".personal", "target", "node_modules", ".cache", "dist", ".codegraph"}
# 离线自检：(名字, 命令, 超时秒)。命令相对仓库根执行。
SELFTESTS = [
    ("config truth", ["bash", "scripts/check-config-truth.sh", "--selftest"], 120),
    ("contract drift", ["bash", "scripts/check-contract-drift.sh", "--selftest"], 120),
    ("design tokens", ["python3", "scripts/check-tokens.py", "--selftest"], 120),
    ("command coverage", ["python3", "scripts/check-command-coverage.py", "--selftest"], 120),
    ("ci selection", ["bash", "scripts/ci-changed-groups.sh", "--selftest"], 180),
    ("ci policy", ["python3", "-I", "scripts/ci_policy.py", "--selftest"], 60),
    ("license list", ["bash", "scripts/gen-licenses.sh", "--selftest"], 180),
    ("PR body", ["python3", "-I", "scripts/pr-body-check.py", "--selftest"], 120),
    ("hardcoded UI text", ["python3", "-I", "scripts/py/check_hardcoded_cn.py", "--selftest"], 120),
    ("discarded results", ["bash", "scripts/check-discarded-results.sh", "--self-test"], 120),
    ("docs manifest", ["python3", "scripts/check-docs-manifest.py", "--self-test"], 120),
    ("commit identity", ["python3", "-I", "scripts/check-commit-identity.py", "--selftest"], 120),
    ("worktree setup", ["bash", "scripts/setup-worktree.sh", "--selftest"], 120),
]
# 单项超时之和大于 static 作业预算；整体再设上限，慢自检不能把作业拖超时。
TOTAL_BUDGET = 480
CHECK_GLOBS = (
    "scripts/**/check-*.sh",
    "scripts/**/check-*.py",
    "scripts/py/check_*.py",
)
# 带校验参数调用 = 在产出判定。CI workflow、复合 action、check.sh、check-contracts.sh 里这样
# 调用自己实现的脚本，改它就可能放宽某处判定，所以必须进 GATE_PATTERNS。
GATE_SOURCES = (
    ".github/workflows",
    ".github/actions",
    "scripts/check.sh",
    "scripts/check-contracts.sh",
)
CHECK_FLAG_RE = re.compile(r"--(?:check(?:-[\w-]+)?|selftest)\b")
SCRIPT_PATH_RE = re.compile(r"\bscripts/[\w./-]+\.(?:sh|py)\b")
# 一条命令里用 && / || / ; / | / 重定向分开的段各自判：只有带校验参数的那一段才算。
SEGMENT_SPLIT_RE = re.compile(r"&&|\|\||;|\||>")
RUN_BLOCK_RE = re.compile(r"^(\s*)(?:-\s*)?run:\s*[|>][-+]?\s*$")


def strip_comment(text: str) -> str:
    """去掉 shell / YAML 的 `#` 注释，引号里的不算。"""
    quote = ""
    for index, char in enumerate(text):
        if quote:
            if char == quote:
                quote = ""
        elif char in "'\"":
            quote = char
        elif char == "#" and (index == 0 or text[index - 1].isspace()):
            return text[:index]
    return text


def command_lines(is_yaml: bool, text: str):
    """逐条命令给出 (行号, 命令文本)。

    `run: |` / `run: >` 的块里逐行判：块内一行一条命令，`\\` 续行才拼接。整块拼成一条会两头
    出错——块内注释在前会把后面的调用截掉（假绿），前一行不带参数会被后一行连累（假红）。
    注释在拼接后去掉，免得注释里的 `--check` 假红。
    """
    lines = text.splitlines()
    index = 0
    while index < len(lines):
        line = lines[index]
        start = index + 1
        block = RUN_BLOCK_RE.match(line) if is_yaml else None
        if block:
            indent = len(block.group(1))
            index += 1
            pending: list[str] = []
            pending_line = start
            while index < len(lines):
                nxt = lines[index]
                if nxt.strip() and len(nxt) - len(nxt.lstrip()) <= indent:
                    break
                content = nxt.strip()
                index += 1
                if not content:
                    continue
                if not pending:
                    pending_line = index
                pending.append(content)
                if content.endswith("\\"):
                    pending[-1] = content[:-1].rstrip()
                    continue
                yield pending_line, strip_comment(" ".join(pending))
                pending = []
            if pending:
                yield pending_line, strip_comment(" ".join(pending))
            continue
        parts = [line]
        while parts[-1].rstrip().endswith("\\") and index + 1 < len(lines):
            parts[-1] = parts[-1].rstrip()[:-1]
            index += 1
            parts.append(lines[index])
        yield start, strip_comment(" ".join(parts))
        index += 1


def load_gate_patterns(root: Path) -> list[re.Pattern[str]]:
    path = root / "scripts/pr-body-check.py"
    spec = importlib.util.spec_from_file_location("pr_body_check", path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"无法载入 {path} 取 GATE_PATTERNS")
    module = importlib.util.module_from_spec(spec)
    # dataclass 之类的装饰器会按 __module__ 回查 sys.modules，不登记就报 NoneType。
    sys.modules[spec.name] = module
    try:
        spec.loader.exec_module(module)
    finally:
        sys.modules.pop(spec.name, None)
    return [re.compile(pattern) for pattern in module.GATE_PATTERNS]


def gate_callsite_failures(root: Path) -> list[str]:
    try:
        patterns = load_gate_patterns(root)
    except (OSError, AttributeError, ImportError) as exc:
        return [f"gate-callsite: 读不到 GATE_PATTERNS（{exc}）"]
    sources: list[Path] = []
    for entry in GATE_SOURCES:
        path = root / entry
        if path.is_dir():
            # 复合 action 的入口是 action.yml，由 workflow 调起，一样是调用点。
            names = ("*.yml", "*.yaml") if path.name == "workflows" else ("action.yml", "action.yaml")
            for pattern in names:
                sources += sorted(path.rglob(pattern))
        elif path.is_file():
            sources.append(path)
    failures: list[str] = []
    reported: set[str] = set()
    for path in sources:
        try:
            text = path.read_text(encoding="utf-8-sig")
        except (UnicodeDecodeError, OSError) as exc:
            # 读不到就红：这条门禁的原则是「读不到不能静默通过」，对源文件也一样。
            failures.append(f"gate-callsite: 读不到源文件 {path.relative_to(root)}（{exc}）")
            continue
        is_yaml = path.suffix in {".yml", ".yaml"}
        for lineno, command in command_lines(is_yaml, text):
            for segment in SEGMENT_SPLIT_RE.split(command):
                if not CHECK_FLAG_RE.search(segment):
                    continue
                for rel in SCRIPT_PATH_RE.findall(segment):
                    if rel in reported or any(p.match(rel) for p in patterns):
                        continue
                    reported.add(rel)
                    rel_source = path.relative_to(root)
                    failures.append(
                        f"gate-callsite {rel}: {rel_source}:{lineno} 带校验参数调用，但不在 GATE_PATTERNS"
                    )
    return failures


def text_files(root: Path):
    for path in root.rglob("*"):
        if not path.is_file():
            continue
        # Judge skips on repository-relative parts: a checkout under ~/.cache would
        # otherwise mark every file as skipped before any reference is found.
        if any(part in SKIP_DIRS for part in path.relative_to(root).parts):
            continue
        if path.stat().st_size > 512 * 1024:
            continue
        try:
            yield path, path.read_text(encoding="utf-8-sig")
        except (UnicodeDecodeError, OSError):
            continue


def syntax_failures(root: Path) -> list[str]:
    failures = []
    for path in sorted(root.glob("scripts/**/*.sh")):
        result = subprocess.run(
            ["bash", "-n", str(path)], capture_output=True, text=True, check=False
        )
        if result.returncode != 0:
            detail = (result.stderr.strip().splitlines() or ["bash -n 失败"])[0]
            failures.append(f"syntax {path.relative_to(root)}: {detail}")
    for path in sorted(root.glob("scripts/**/*.py")):
        try:
            # utf-8-sig: a BOM is legal Python but ast.parse rejects it as non-printable.
            ast.parse(path.read_text(encoding="utf-8-sig"))
        except SyntaxError as exc:
            failures.append(f"syntax {path.relative_to(root)}: line {exc.lineno}: {exc.msg}")
        except UnicodeDecodeError:
            failures.append(f"syntax {path.relative_to(root)}: 不是 UTF-8")
    return failures


def orphan_failures(root: Path) -> list[str]:
    checks = sorted({p for pattern in CHECK_GLOBS for p in root.glob(pattern)})
    if not checks:
        return [f"orphans: {root}/scripts 下没有任何 check-* 脚本（路径不对？）"]
    referenced: dict[str, set[Path]] = {p.name: set() for p in checks}
    for path, text in text_files(root):
        # Dotfiles (.gitignore and friends) list paths, they do not call anything.
        if path.name.startswith("."):
            continue
        for name in referenced:
            if name in text:
                referenced[name].add(path)
    failures = []
    for path in checks:
        others = referenced[path.name] - {path}
        if not others:
            rel = path.relative_to(root)
            failures.append(f"orphan {rel}: 没有任何调用点或文档引用")
    return failures


def gen_bindings_selftest() -> list[str]:
    """gen-bindings 的忙分支与超时：假 cargo 前置，不真编译。

    1. 有 cargo 在跑时自动改用独立 target 目录（`.cache/target-gen-bindings/<键>`）；
    2. 显式 `GEN_BINDINGS_TARGET_DIR` 时按 `GEN_BINDINGS_TIMEOUT` 超时退出，不无限等。
    """
    failures: list[str] = []
    repo = Path(__file__).resolve().parent.parent
    fast_cargo = (
        "#!/bin/sh\n"
        'printf "%s\\n" "${CARGO_TARGET_DIR:-}" > "$FAKE_CARGO_LOG"\n'
        "for last; do :; done\n"
        'printf "// fake bindings\\n" > "$last"\n'
    )
    slow_cargo = "#!/bin/sh\nsleep 30\n"
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        root = base / "repo"
        (root / "scripts/lib").mkdir(parents=True)
        (root / "apps/desktop/src/lib").mkdir(parents=True)
        (root / ".cache/sherpa-libs").mkdir(parents=True)
        for rel in ("scripts/gen-bindings.sh", "scripts/lib/common.sh"):
            target = root / rel
            target.write_bytes((repo / rel).read_bytes())
        out = root / "apps/desktop/src/lib/bindings.ts"
        out.write_text("// existing\n", encoding="utf-8")
        # 假 HOME：别让 gen-bindings 把真 ~/.cargo/bin 注入 PATH，否则会真跑 cargo。
        home = base / "home"
        home.mkdir()
        env_base = {
            "HOME": str(home),
            "PATH": "",
            "LANG": "C.UTF-8",
        }

        def make_cargo(name: str, body: str, pgrep_out=None) -> Path:
            bindir = base / name
            bindir.mkdir()
            exe = bindir / "cargo"
            exe.write_text(body, encoding="utf-8")
            exe.chmod(0o755)
            if pgrep_out is not None:
                # 空闲分支要确定性：机器上别的 cargo（并行编译）会让 gen-bindings 合法地换目录。
                pg = bindir / "pgrep"
                pg.write_text(f'#!/bin/sh\ncat "{pgrep_out}" 2>/dev/null\n', encoding="utf-8")
                pg.chmod(0o755)
            return bindir

        def run_gen(bindir: Path, extra: dict[str, str]) -> subprocess.CompletedProcess[str]:
            env = {
                **env_base,
                "PATH": f"{bindir}:{os.environ.get('PATH', '/usr/bin:/bin')}",
                **extra,
            }
            return subprocess.run(
                ["bash", "scripts/gen-bindings.sh"],
                cwd=root,
                env=env,
                capture_output=True,
                text=True,
                timeout=120,
            )

        # 1. 忙分支：pgrep 报告有个 cargo 在跑，gen-bindings 应换独立 target、把超时抬到 580 并继续。
        # 用 pgrep 桩而不是真 cargo 进程：macOS 不允许执行系统二进制（/bin/sleep）的副本（SIGKILL），
        # 而机器上别的 cargo 又会让这条用例时绿时红。桩返回本进程 PID，ps 能看到命令行，等价于「有 cargo 在跑」。
        busy_pids = base / "busy.pids"
        busy_pids.write_text(f"{os.getpid()}\n", encoding="utf-8")
        log = base / "cargo-target.log"
        result = run_gen(
            make_cargo("fast", fast_cargo, pgrep_out=busy_pids),
            {"FAKE_CARGO_LOG": str(log), "GEN_BINDINGS_TIMEOUT": "60"},
        )
        if result.returncode != 0:
            failures.append(
                f"gen-bindings 忙分支: 退出码 {result.returncode}（{result.stderr.strip()[-200:]}）"
            )
        if "自动改用独立 target 目录" not in result.stdout:
            failures.append(
                f"gen-bindings 忙分支: 没有报告改用独立 target（输出 {result.stdout.strip()[-200:]}）"
            )
        # 忙分支还负责把超时抬到 580（gen-bindings.sh 里 P-76 那行）；只查「换了目录」删掉那行也照样绿。
        if "抬到 580 秒" not in result.stdout:
            failures.append(
                f"gen-bindings 忙分支: 没有把超时抬到 580 秒（输出 {result.stdout.strip()[-200:]}）"
            )
        chosen = log.read_text(encoding="utf-8").strip() if log.exists() else ""
        expected = str((root / ".cache/target-gen-bindings").resolve())
        # 必须带 worktree 键：少了它所有 worktree 共用一份 target，会串别的分支的 artifact（E0432）。
        key = chosen[len(expected) + 1 :] if chosen.startswith(expected + "/") else ""
        if not key.isdigit():
            failures.append(
                f"gen-bindings 忙分支: CARGO_TARGET_DIR 是 {chosen or '空'}，不是 {expected}/<worktree 键>"
            )
        # 1b. 反向：没有 cargo 在跑时不换 target，否则自检分不清「换了」和「总会换」。
        # pgrep 用桩返回空，不受本机其他编译影响；这条只验 gen-bindings 的分支，不验 pgrep 本身。
        empty_pids = base / "no-cargo.pids"
        empty_pids.write_text("", encoding="utf-8")
        quiet_log = base / "cargo-target-quiet.log"
        result = run_gen(
            make_cargo("fast-quiet", fast_cargo, pgrep_out=empty_pids),
            {"FAKE_CARGO_LOG": str(quiet_log), "GEN_BINDINGS_TIMEOUT": "60"},
        )
        if result.returncode != 0:
            failures.append(
                f"gen-bindings 空闲分支: 退出码 {result.returncode}（{result.stderr.strip()[-200:]}）"
            )
        if "自动改用独立 target 目录" in result.stdout:
            failures.append(
                f"gen-bindings 空闲分支: 没有其他 cargo 却换了独立 target（输出 {result.stdout.strip()[-200:]}）"
            )
        quiet_chosen = quiet_log.read_text(encoding="utf-8").strip() if quiet_log.exists() else ""
        if quiet_chosen:
            failures.append(
                f"gen-bindings 空闲分支: CARGO_TARGET_DIR 被设成 {quiet_chosen}，应为空"
            )

        # 2. 超时：显式独立 target + 2 秒预算，假 cargo 睡眠，必须按 GEN_BINDINGS_TIMEOUT 退出。
        standalone = base / "standalone-target"
        started = time.monotonic()
        result = run_gen(
            make_cargo("slow", slow_cargo),
            {"GEN_BINDINGS_TARGET_DIR": str(standalone), "GEN_BINDINGS_TIMEOUT": "2"},
        )
        elapsed = time.monotonic() - started
        if result.returncode == 0:
            failures.append("gen-bindings 超时分支: 睡眠的假 cargo 没有被超时终止（退出码 0）")
        if "生成超时（2 秒）" not in result.stderr:
            failures.append(
                f"gen-bindings 超时分支: 报错里没有「生成超时（2 秒）」（{result.stderr.strip()[-200:]}）"
            )
        # 报错文案写的是变量值，改错 with_timeout 的秒数时文案不变；墙钟才抓得住。
        if not 1.5 <= elapsed <= 8:
            failures.append(
                f"gen-bindings 超时分支: 实际用了 {elapsed:.1f}s，不在 2 秒预算的 1.5–8s 内"
            )
    return failures


def selftest_failures(root: Path) -> list[str]:
    failures = []
    deadline = time.monotonic() + TOTAL_BUDGET
    for name, argv, timeout in SELFTESTS:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            failures.append(
                f"selftest {name}: skipped, the {TOTAL_BUDGET}s total budget is spent; "
                f"rerun it alone with: {' '.join(argv)}"
            )
            continue
        try:
            result = subprocess.run(
                argv,
                cwd=root,
                capture_output=True,
                text=True,
                timeout=min(timeout, remaining),
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as exc:
            failures.append(f"selftest {name}: {exc}; rerun it alone with: {' '.join(argv)}")
            continue
        if result.returncode != 0:
            # The failing assertion is usually a few lines above the end of the output and the
            # exit code alone says nothing, so print more of it plus the command that reproduces.
            output = (result.stdout + result.stderr).strip().splitlines() or ["(no output)"]
            detail = "\n".join(f"    {line}" for line in output[-20:])
            failures.append(
                f"selftest {name} failed (exit {result.returncode}); "
                f"rerun it alone with: {' '.join(argv)}\n{detail}"
            )
    return failures


def run(root: Path, with_selftests: bool) -> list[str]:
    failures = syntax_failures(root) + orphan_failures(root) + gate_callsite_failures(root)
    if with_selftests:
        failures += selftest_failures(root)
    return failures


def meta_selftest_failures() -> list[str]:
    """Prove the checks themselves can go red, on throwaway fixture trees."""
    failures: list[str] = gen_bindings_selftest()

    def write_fixture(root: Path) -> None:
        (root / "scripts").mkdir(parents=True)
        (root / "README.md").write_text("run scripts/check-used.sh and note\n", encoding="utf-8")
        (root / "scripts/check-used.sh").write_text("#!/usr/bin/env bash\ntrue\n", encoding="utf-8")
        (root / "scripts/check-orphan.sh").write_text("#!/usr/bin/env bash\ntrue\n", encoding="utf-8")
        (root / "scripts/broken.sh").write_text("if [ 1 ; then\n", encoding="utf-8")
        (root / "scripts/broken.py").write_text("def f(:\n", encoding="utf-8")
        (root / "scripts/py").mkdir()
        (root / "scripts/py/check_orphan_underscore.py").write_text("x = 1\n", encoding="utf-8")
        (root / "scripts/broken_bom.py").write_text("\ufeffx = 1\n", encoding="utf-8")
        (root / ".gitignore").write_text("scripts/check-orphan.sh\n", encoding="utf-8")
        (root / "scripts/lib.sh").write_text("true\n", encoding="utf-8")
        # 门禁口径：带校验参数被调用的必须命中 GATE_PATTERNS；只实现了 --check、没人调用
        # 的不是门禁，不能红。
        (root / "scripts/pr-body-check.py").write_text(
            'GATE_PATTERNS = (\n    r"^scripts/check(?:[-_.][^/]*)?\\.(?:sh|py)$",\n)\n',
            encoding="utf-8",
        )
        (root / ".github/workflows").mkdir(parents=True)
        (root / ".github/workflows/ci.yml").write_text(
            "jobs:\n"
            "  static:\n"
            "    steps:\n"
            "      - run: bash scripts/gen-unguarded.sh --check\n"
            "      - run: bash scripts/check-used.sh --check\n"
            "      - run: bash scripts/tool-box.sh --help\n"
            "      - run: bash scripts/lib.sh\n"
            "      # - run: bash scripts/gen-commented.sh --check\n"
            "      - run: |\n"
            "          bash scripts/gen-inline.sh \\\n"
            "            --check\n"
            "      - run: |\n"
            "          # 先说明这一步在做什么\n"
            "          bash scripts/gen-block-after-comment.sh --check\n"
            "      - run: |\n"
            "          bash scripts/gen-block-plain.sh\n"
            "          bash scripts/gen-block-flag.sh --check\n",
            encoding="utf-8",
        )
        (root / ".github/actions/gen").mkdir(parents=True, exist_ok=True)
        (root / ".github/actions/gen/action.yml").write_text(
            "runs:\n  using: composite\n  steps:\n    - run: bash scripts/gen-action.sh --check\n",
            encoding="utf-8",
        )
        (root / "scripts/gen-unguarded.sh").write_text("#!/usr/bin/env bash\ntrue\n", encoding="utf-8")
        (root / "scripts/gen-commented.sh").write_text("#!/usr/bin/env bash\ntrue\n", encoding="utf-8")
        (root / "scripts/gen-inline.sh").write_text("#!/usr/bin/env bash\ntrue\n", encoding="utf-8")
        (root / "scripts/gen-block-after-comment.sh").write_text(
            "#!/usr/bin/env bash\ntrue\n", encoding="utf-8"
        )
        (root / "scripts/gen-block-plain.sh").write_text("#!/usr/bin/env bash\ntrue\n", encoding="utf-8")
        (root / "scripts/gen-block-flag.sh").write_text("#!/usr/bin/env bash\ntrue\n", encoding="utf-8")
        (root / "scripts/gen-action.sh").write_text("#!/usr/bin/env bash\ntrue\n", encoding="utf-8")
        (root / "scripts/tool-box.sh").write_text(
            '#!/usr/bin/env bash\ncase "$1" in --check) true ;; esac\n', encoding="utf-8"
        )

    def verify_fixture(root: Path, label: str) -> None:
        found = run(root, with_selftests=False)
        wanted = (
            "syntax scripts/broken.sh",
            "syntax scripts/broken.py",
            "orphan scripts/check-orphan.sh",
            "orphan scripts/py/check_orphan_underscore.py",
            "gate-callsite scripts/gen-unguarded.sh",
            "gate-callsite scripts/gen-inline.sh",
            "gate-callsite scripts/gen-action.sh",
            "gate-callsite scripts/gen-block-after-comment.sh",
            "gate-callsite scripts/gen-block-flag.sh",
        )
        for key in wanted:
            if not any(item.startswith(key) for item in found):
                failures.append(f"selftest of selftest ({label}): 未捕获 {key}（实际 {found}）")
        if any("broken_bom" in item for item in found):
            failures.append(f"selftest of selftest ({label}): BOM 文件被误判为语法错误（{found}）")
        if any("check-used" in item for item in found):
            failures.append(f"selftest of selftest ({label}): 被引用的脚本误报（{found}）")
        if any("gate-callsite scripts/tool-box.sh" in item for item in found):
            failures.append(
                f"selftest of selftest ({label}): 只实现了 --check、没人调用的脚本被误判为门禁（{found}）"
            )
        if any("gate-callsite scripts/gen-commented.sh" in item for item in found):
            failures.append(
                f"selftest of selftest ({label}): 注释里的 --check 被当成调用（{found}）"
            )
        if any("gate-callsite scripts/gen-block-plain.sh" in item for item in found):
            failures.append(
                f"selftest of selftest ({label}): 块内不带参数的上一行被下一行连累（{found}）"
            )

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        write_fixture(root)
        verify_fixture(root, "正常 checkout")
    # A checkout can live under a directory whose name is also a skip dir; that
    # ancestor must not turn every file into an orphan.
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) / ".cache" / "ptt-interpreter"
        write_fixture(root)
        verify_fixture(root, "checkout 位于 .cache 下")
    return failures


def main(argv: list[str]) -> int:
    with_meta = argv == ["--selftest"]
    if argv and not with_meta:
        print("Usage: python3 -I scripts/check-scripts.py [--selftest]", file=sys.stderr)
        return 2
    root = Path(__file__).resolve().parent.parent
    failures = run(root, with_selftests=True)
    if with_meta:
        # --selftest adds the meta check; it must not replace the checks above, or the static
        # group would lose syntax, orphan and gate-callsite detection the moment it is wired in.
        failures += meta_selftest_failures()
    if failures:
        for failure in failures:
            print(f"FAIL: {failure}")
        return 1
    scripts = len(list(root.glob("scripts/**/*.sh"))) + len(list(root.glob("scripts/**/*.py")))
    print(
        f"Script suite: {scripts} scripts parse, every check script is referenced, "
        f"{len(SELFTESTS)} selftests pass"
        + (", and the checker's own selftest passes" if with_meta else "")
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
