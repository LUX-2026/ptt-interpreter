#!/usr/bin/env bash
# Usage: bash scripts/ci-changed-groups.sh <base-sha>
# Prints "rust=<bool>", "rust_tests=<bool>" and "frontend=<bool>" on stdout (for $GITHUB_OUTPUT);
# diagnostics go to stderr. Groups come from .github/ci-paths.yml:
#   rust       — rust=false only when every changed file matches a no_rust pattern.
#   rust_tests — false when every changed file matches no_rust or no_rust_tests (tooling, CI config,
#                spec Markdown: the lint job still runs and exercises them, the test jobs add nothing).
#   frontend   — false only when no changed file matches a frontend_paths pattern.
# Any change under a rust_tests_required path forces rust=true and rust_tests=true, whatever the
# pattern sections say: the force list is the second line of defence against an over-broad pattern.
# Any doubt (yq or the config missing, empty pattern list, empty or unreadable diff) means true.
# Test hooks: CI_PATHS_FILE overrides the config path, CI_CHANGED_FILES replaces the git diff.
# 自检：bash scripts/ci-changed-groups.sh --selftest（需要 yq；缺 yq 时跳过）。除选组用例外还校验
# 三条不变量：no_rust 不得命中 never_skip/rust_tests_required 下的已跟踪文件；每个 pattern 至少
# 命中一个已跟踪文件（抓死模式）；每处 include_str! 的目标都被 rust_tests_required 覆盖。
set -euo pipefail
base="${1:?usage: ci-changed-groups.sh <base-sha> | --selftest}"
cfg="${CI_PATHS_FILE:-.github/ci-paths.yml}"

selftest() {
  command -v yq >/dev/null 2>&1 || { echo "!! 跳过：未安装 yq"; return 0; }
  local fail=0 name want files got cfgf i many pad tmpdir
  tmpdir="$(mktemp -d)"
  run_case() {
    name="$1"; want="$2"; files="$3"; cfgf="${4:-$cfg}"
    got="$(CI_PATHS_FILE="$cfgf" CI_CHANGED_FILES="$files" bash "$0" HEAD 2>/dev/null || true)"
    if [ "$got" = "$want" ]; then
      echo "ok   $name"
    else
      echo "FAIL $name"
      echo "  got:  $(echo "$got" | tr '\n' ' ')"
      echo "  want: $(echo "$want" | tr '\n' ' ')"
      fail=1
    fi
  }
  run_expect_reject() {
    name="$1"; files="$2"; cfgf="$3"
    if CI_PATHS_FILE="$cfgf" CI_CHANGED_FILES="$files" bash "$0" HEAD >/dev/null 2>&1; then
      echo "FAIL $name: selector accepted an over-broad config"; fail=1
    else
      echo "ok   $name"
    fi
  }
  run_case "docs + rust" \
    "$(printf 'rust=true\nrust_tests=true\nfrontend=false')" \
    "$(printf 'docs/pitfalls.md\napps/desktop/src-tauri/src/lib.rs')"
  run_case "spec/tooling only: lint yes, tests no" \
    "$(printf 'rust=true\nrust_tests=false\nfrontend=true')" \
    "$(printf '.github/workflows/ci.yml\nspec/ipc/04-settings-subpages.md\nscripts/check.sh')"
  run_case "docs only" \
    "$(printf 'rust=false\nrust_tests=false\nfrontend=false')" \
    "$(printf 'README.md\ndocs/pitfalls.md')"
  run_case "frontend" \
    "$(printf 'rust=true\nrust_tests=true\nfrontend=true')" \
    "$(printf 'apps/desktop/src/lib/home/HomePage.svelte')"
  # 旧写法 `grep -v ... | grep -q .` 在 pipefail 下会因 SIGPIPE 误判：后者命中一行就退出，
  # 前者还在写就被打断。只有非跳过行足够多、撑满管道缓冲（Linux 64 KiB）时才稳定复现。
  # 上限同样存在：这个列表经环境变量传入，Linux 单个环境变量上限 128 KiB，超了整个 exec 失败、
  # 输出为空（macOS 上限高得多，本地发现不了）。所以总量取 ~75 KiB：大于管道缓冲，小于环境变量上限。
  pad="$(printf 'x%.0s' {1..30})"
  many="apps/desktop/src-tauri/src/lib.rs"
  i=1
  while [ "$i" -le 1200 ]; do many="$many$(printf '\napps/desktop/src-tauri/src/%s%d.rs' "$pad" "$i")"; i=$((i + 1)); done
  run_case "rust line first, many rust lines after (pipe buffer)" \
    "$(printf 'rust=true\nrust_tests=true\nfrontend=false')" "$many"
  # 攻击反例：攻击者删掉 never_skip 再写一条过宽的模式，试图跳过 Rust 作业。
  # no_rust 命中 rust_tests_required 下的已跟踪文件时守卫直接拒绝配置；
  # no_rust_tests 不被守卫覆盖，靠 rust_tests_required 命中即强制两个作业兜住。
  cat >"$tmpdir/attack-no-rust.yml" <<'YAML'
no_rust:
  - pattern: 'crates/'
    reason: attack
no_rust_tests:
  - pattern: 'scripts/'
    reason: x
frontend_paths:
  - pattern: 'apps/'
    reason: x
rust_tests_required:
  - path: crates/
    reason: the Rust sources
never_skip: []
YAML
  run_expect_reject "attack: no_rust matching crates/ is rejected" \
    "crates/store/src/sqlite.rs" "$tmpdir/attack-no-rust.yml"
  cat >"$tmpdir/attack-no-tests.yml" <<'YAML'
no_rust:
  - pattern: 'README\.md$'
    reason: x
no_rust_tests:
  - pattern: 'crates/.*/src/'
    reason: attack
frontend_paths:
  - pattern: 'apps/'
    reason: x
rust_tests_required:
  - path: crates/
    reason: the Rust sources
never_skip: []
YAML
  run_case "attack: no_rust_tests matches crates/ is overridden" \
    "$(printf 'rust=true\nrust_tests=true\nfrontend=false')" \
    "crates/store/src/sqlite.rs" "$tmpdir/attack-no-tests.yml"
  # 空或缺失的 rust_tests_required 必须按「全跑」处理：它是 include_str! 目标的唯一兜底，
  # 静默为空就等于让改 spec 里的运行时提示词绕过测试。
  cat >"$tmpdir/no-required.yml" <<'YAML'
no_rust:
  - pattern: '^README\.md$'
    reason: x
no_rust_tests:
  - pattern: 'scripts/'
    reason: x
frontend_paths:
  - pattern: 'apps/'
    reason: x
never_skip: []
YAML
  run_case "missing rust_tests_required runs every job" \
    "$(printf 'rust=true\nrust_tests=true\nfrontend=true')" \
    "scripts/fetch-models.sh" "$tmpdir/no-required.yml"
  # 不变量 1：no_rust 不得命中 never_skip ∪ rust_tests_required 下的已跟踪文件。
  # （运行期同样执行；这里在自检里再跑一次，让配置错误在改配置时就暴露。）
  if guard_err="$(bash "$0" HEAD 2>&1 >/dev/null)"; then
    echo "ok   guard: no_rust does not cover never_skip/rust_tests_required"
  else
    echo "FAIL guard: $(printf '%s' "$guard_err" | head -1)"; fail=1
  fi
  # 不变量 2：每个 pattern 至少命中一个已跟踪文件，否则就是永远不生效的死模式。
  local section pat n
  for section in no_rust no_rust_tests frontend_paths; do
    while IFS= read -r pat; do
      [ -n "$pat" ] || continue
      n="$(git -c core.quotePath=false ls-files | grep -cE "^($pat)" || true)"
      if [ "$n" -eq 0 ]; then
        echo "FAIL dead pattern in $section: '$pat' matches no tracked file"; fail=1
      fi
    done < <(yq "(.$section // [])[].pattern" "$cfg")
  done
  [ "$fail" -ne 0 ] || echo "ok   every pattern matches at least one tracked file"
  # 不变量 3：每处 include_str! 的目标都必须被 rust_tests_required 覆盖，否则改它就能跳过测试。
  if command -v python3 >/dev/null 2>&1; then
    if REQ_PATHS="$(yq '(.rust_tests_required // [])[].path' "$cfg")" python3 - <<'PY'
import os, re, sys
req = [p for p in os.environ.get("REQ_PATHS", "").splitlines() if p]
def covered(p):
    return any(p.startswith(r) if r.endswith("/") else p == r for r in req)
bad = []
for base in ("crates", "apps"):
    for dirpath, _, files in os.walk(base):
        for name in files:
            if not name.endswith(".rs"):
                continue
            src = os.path.join(dirpath, name)
            try:
                text = open(src, encoding="utf-8").read()
            except OSError:
                continue
            for m in re.finditer(r'include_str!\(\s*"([^"]+)"', text):
                target = os.path.normpath(os.path.join(os.path.dirname(src), m.group(1)))
                if not covered(target):
                    bad.append(f"{src}: include_str! {target}")
for line in sorted(set(bad)):
    print(f"FAIL not covered by rust_tests_required: {line}")
sys.exit(1 if bad else 0)
PY
    then echo "ok   every include_str! target is covered"; else fail=1; fi
  else
    echo "!! 跳过 include_str! 覆盖检查：未安装 python3"
  fi
  if [ "$fail" -ne 0 ]; then
    rm -r "$tmpdir"
    echo "ci-changed-groups 自检：未通过"
    return 1
  fi
  rm -r "$tmpdir"
  echo "ci-changed-groups 自检通过"
}

if [ "$base" = "--selftest" ]; then
  selftest
  exit $?
fi

all() { echo "rust=true"; echo "rust_tests=true"; echo "frontend=true"; echo "ci-changed-groups: running all jobs ($1)" >&2; exit 0; }

command -v yq >/dev/null || all "yq not found"
[ -f "$cfg" ] || all "$cfg not found"
skip_patterns="$(yq '(.no_rust // [])[].pattern' "$cfg" | paste -sd'|' - || true)"
extra_patterns="$(yq '(.no_rust_tests // [])[].pattern' "$cfg" | paste -sd'|' - || true)"
front_patterns="$(yq '(.frontend_paths // [])[].pattern' "$cfg" | paste -sd'|' - || true)"
required_patterns="$(yq '(.rust_tests_required // [])[].path' "$cfg" | paste -sd'|' - || true)"
[ -n "$skip_patterns" ] || all "no no_rust patterns"
[ -n "$extra_patterns" ] || all "no no_rust_tests patterns"
[ -n "$front_patterns" ] || all "no frontend_paths patterns"
[ -n "$required_patterns" ] || all "no rust_tests_required paths"

# Guard: a no_rust pattern must never match a tracked file under never_skip or rust_tests_required.
# core.quotePath=false keeps non-ASCII paths literal so they can be matched at all.
guard_paths="$({ yq '(.never_skip // [])[].path' "$cfg"; yq '(.rust_tests_required // [])[].path' "$cfg"; } | sort -u)" \
  || all "cannot read $cfg"
while IFS= read -r path; do
  [ -n "$path" ] || continue
  bad="$(git -c core.quotePath=false ls-files -- "$path" | grep -E "^($skip_patterns)" | head -3 || true)"
  if [ -n "$bad" ]; then
    echo "ci-changed-groups: config error: a no_rust pattern matches files under never_skip/rust_tests_required '$path':" >&2
    echo "$bad" >&2
    exit 1
  fi
done <<< "$guard_paths"

changed="${CI_CHANGED_FILES-$(git -c core.quotePath=false diff --name-only --no-renames "$base" HEAD)}"
echo "changed files:" >&2; echo "$changed" >&2
[ -n "$changed" ] || all "empty diff"

# 不要在 pipefail 下写 `grep -v ... | grep -q .`：后者命中一行就退出，前者收到 SIGPIPE
# （"grep: write error: Broken pipe"）并被 pipefail 判为失败，结果永远走 else、Rust job 被跳过。
non_skip="$(grep -vE "^($skip_patterns)" <<< "$changed" || true)"
if [ -n "$non_skip" ]; then
  rust=true
else
  rust=false
  echo "ci-changed-groups: nothing that affects Rust changed, skipping Rust jobs" >&2
fi

non_tests="$(grep -vE "^($skip_patterns|$extra_patterns)" <<< "$changed" || true)"
if [ -n "$non_tests" ]; then
  rust_tests=true
else
  rust_tests=false
  echo "ci-changed-groups: tooling/docs change, skipping Rust test and real-time jobs" >&2
fi

if grep -qE "^($front_patterns)" <<< "$changed"; then
  frontend=true
else
  frontend=false
  echo "ci-changed-groups: no frontend paths changed, skipping the frontend job" >&2
fi

if [ -n "$required_patterns" ] && grep -qE "^($required_patterns)" <<< "$changed"; then
  if [ "$rust" = false ] || [ "$rust_tests" = false ]; then
    echo "ci-changed-groups: rust_tests_required matched; forcing Rust jobs" >&2
  fi
  rust=true
  rust_tests=true
fi

echo "rust=$rust"
echo "rust_tests=$rust_tests"
echo "frontend=$frontend"
