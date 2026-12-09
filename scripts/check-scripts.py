#!/usr/bin/env python3
"""脚本套件健康检查：语法、孤儿门禁、离线自检。

- scripts/ 下每个 `.sh` 过 `bash -n`，每个 `.py` 过一次语法解析（不产生 `__pycache__`）。
- 每个 `check-*.sh` / `check-*.py` / `scripts/py/check_*.py` 必须至少被另一个文件引用
  （调用或文档点名），否则是写了没人用的孤儿门禁。
- 运行一组不联网、不需要 cargo/pnpm 的自检，保证门禁脚本自身可红可绿。

用法：python3 -I scripts/check-scripts.py [--selftest]
退出码：0 通过；1 有失败；2 用法错误。
"""
import ast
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
]
# 单项超时之和大于 static 作业预算；整体再设上限，慢自检不能把作业拖超时。
TOTAL_BUDGET = 480
CHECK_GLOBS = (
    "scripts/**/check-*.sh",
    "scripts/**/check-*.py",
    "scripts/py/check_*.py",
)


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


def selftest_failures(root: Path) -> list[str]:
    failures = []
    deadline = time.monotonic() + TOTAL_BUDGET
    for name, argv, timeout in SELFTESTS:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            failures.append(f"selftest {name}: 跳过，已用满 {TOTAL_BUDGET}s 总预算")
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
            failures.append(f"selftest {name}: {exc}")
            continue
        if result.returncode != 0:
            tail = (result.stdout + result.stderr).strip().splitlines()[-3:]
            failures.append(f"selftest {name} (exit {result.returncode}): {' / '.join(tail)}")
    return failures


def run(root: Path, with_selftests: bool) -> list[str]:
    failures = syntax_failures(root) + orphan_failures(root)
    if with_selftests:
        failures += selftest_failures(root)
    return failures


def selftest() -> int:
    failures: list[str] = []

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

    def verify_fixture(root: Path, label: str) -> None:
        found = run(root, with_selftests=False)
        wanted = (
            "syntax scripts/broken.sh",
            "syntax scripts/broken.py",
            "orphan scripts/check-orphan.sh",
            "orphan scripts/py/check_orphan_underscore.py",
        )
        for key in wanted:
            if not any(item.startswith(key) for item in found):
                failures.append(f"selftest of selftest ({label}): 未捕获 {key}（实际 {found}）")
        if any("broken_bom" in item for item in found):
            failures.append(f"selftest of selftest ({label}): BOM 文件被误判为语法错误（{found}）")
        if any("check-used" in item for item in found):
            failures.append(f"selftest of selftest ({label}): 被引用的脚本误报（{found}）")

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
    if failures:
        for failure in failures:
            print(f"FAIL: {failure}", file=sys.stderr)
        return 1
    print("check-scripts selftest: OK（语法错误与孤儿都能判红，被引用的不误报）")
    return 0


def main(argv: list[str]) -> int:
    if argv and argv[0] == "--selftest":
        return selftest()
    if argv:
        print("用法：python3 -I scripts/check-scripts.py [--selftest]", file=sys.stderr)
        return 2
    root = Path(__file__).resolve().parent.parent
    failures = run(root, with_selftests=True)
    if failures:
        for failure in failures:
            print(f"FAIL: {failure}")
        return 1
    scripts = len(list(root.glob("scripts/**/*.sh"))) + len(list(root.glob("scripts/**/*.py")))
    print(f"脚本套件：{scripts} 个脚本语法通过；检查脚本均有引用；{len(SELFTESTS)} 个自检通过")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
