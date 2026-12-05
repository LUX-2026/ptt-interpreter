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
set -euo pipefail
base="${1:?usage: ci-changed-groups.sh <base-sha>}"
cfg="${CI_PATHS_FILE:-.github/ci-paths.yml}"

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

changed="${CI_CHANGED_FILES-$(git diff --name-only --no-renames "$base" HEAD)}"
echo "changed files:" >&2; echo "$changed" >&2
[ -n "$changed" ] || all "empty diff"

if grep -vE "^($skip_patterns)" <<< "$changed" | grep -q .; then
  rust=true
else
  rust=false
  echo "ci-changed-groups: nothing that affects Rust changed, skipping Rust jobs" >&2
fi

if grep -vE "^($skip_patterns|$extra_patterns)" <<< "$changed" | grep -q .; then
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
