#!/usr/bin/env bash
# Usage: bash scripts/ci-changed-groups.sh <base-sha>
# Prints "rust=<bool>", "rust_tests=<bool>" and "frontend=<bool>" on stdout (for $GITHUB_OUTPUT);
# diagnostics go to stderr. Groups come from .github/ci-paths.yml:
#   rust       — rust=false only when every changed file matches a no_rust pattern.
#   rust_tests — false when every changed file matches no_rust or no_rust_tests (tooling, CI config,
#                spec Markdown: the lint job still runs and exercises them, the test jobs add nothing).
#   frontend   — false only when no changed file matches a frontend_paths pattern.
# Any doubt (yq or the config missing, empty pattern list, empty or unreadable diff) means true.
# Test hooks: CI_PATHS_FILE overrides the config path, CI_CHANGED_FILES replaces the git diff.
# 自检：bash scripts/ci-changed-groups.sh --selftest（需要 yq；缺 yq 时跳过）。历史上曾在
# pipefail 下用 `grep -v | grep -q` 判组，SIGPIPE 让 Rust job 永远被跳过；用例 5 专门覆盖这条路径。
set -euo pipefail
base="${1:?usage: ci-changed-groups.sh <base-sha> | --selftest}"
cfg="${CI_PATHS_FILE:-.github/ci-paths.yml}"

selftest() {
  command -v yq >/dev/null 2>&1 || { echo "!! 跳过：未安装 yq"; return 0; }
  local fail=0 name want files got i many
  run_case() {
    name="$1"; want="$2"; files="$3"
    got="$(CI_CHANGED_FILES="$files" bash "$0" HEAD 2>/dev/null || true)"
    if [ "$got" = "$want" ]; then
      echo "ok   $name"
    else
      echo "FAIL $name"
      echo "  got:  $(echo "$got" | tr '\n' ' ')"
      echo "  want: $(echo "$want" | tr '\n' ' ')"
      fail=1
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
  if [ "$fail" -ne 0 ]; then
    echo "ci-changed-groups 自检：未通过"
    return 1
  fi
  echo "ci-changed-groups 自检通过"
}

if [ "$base" = "--selftest" ]; then
  selftest
  exit $?
fi

all() { echo "rust=true"; echo "rust_tests=true"; echo "frontend=true"; echo "ci-changed-groups: running all jobs ($1)" >&2; exit 0; }

command -v yq >/dev/null || all "yq not found"
[ -f "$cfg" ] || all "$cfg not found"
skip_patterns="$(yq '.no_rust[].pattern' "$cfg" | paste -sd'|' - || true)"
extra_patterns="$(yq '.no_rust_tests[].pattern' "$cfg" | paste -sd'|' - || true)"
front_patterns="$(yq '.frontend_paths[].pattern' "$cfg" | paste -sd'|' - || true)"
[ -n "$skip_patterns" ] || all "no no_rust patterns"
[ -n "$extra_patterns" ] || all "no no_rust_tests patterns"
[ -n "$front_patterns" ] || all "no frontend_paths patterns"

# Guard: a no_rust pattern must never match a tracked file under a never_skip path.
while IFS= read -r path; do
  [ -n "$path" ] || continue
  bad="$(git ls-files -- "$path" | grep -E "^($skip_patterns)" | head -3 || true)"
  if [ -n "$bad" ]; then
    echo "ci-changed-groups: config error: a no_rust pattern matches files under never_skip '$path':" >&2
    echo "$bad" >&2
    exit 1
  fi
done < <(yq '.never_skip[].path' "$cfg")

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

echo "rust=$rust"
echo "rust_tests=$rust_tests"
echo "frontend=$frontend"
