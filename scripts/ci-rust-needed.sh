#!/usr/bin/env bash
# Usage: bash scripts/ci-rust-needed.sh <base-sha>
# Prints "rust=true" or "rust=false" on stdout (for $GITHUB_OUTPUT); diagnostics go to stderr.
# rust=false only when every file changed since <base-sha> matches a docs_only pattern in .github/ci-paths.yml.
# Any doubt (yq or the config missing, empty pattern list, empty diff) means rust=true.
# Test hooks: CI_PATHS_FILE overrides the config path, CI_CHANGED_FILES replaces the git diff.
set -euo pipefail
base="${1:?usage: ci-rust-needed.sh <base-sha>}"
cfg="${CI_PATHS_FILE:-.github/ci-paths.yml}"

run() { echo "rust=true"; echo "ci-rust-needed: running Rust jobs ($1)" >&2; exit 0; }

command -v yq >/dev/null || run "yq not found"
[ -f "$cfg" ] || run "$cfg not found"
patterns="$(yq '.docs_only[].pattern' "$cfg" | paste -sd'|' - || true)"
[ -n "$patterns" ] || run "no docs_only patterns"

# Guard: a docs_only pattern must never match a tracked file under a never_skip path.
while IFS= read -r path; do
  [ -n "$path" ] || continue
  bad="$(git ls-files -- "$path" | grep -E "^($patterns)" | head -3 || true)"
  if [ -n "$bad" ]; then
    echo "ci-rust-needed: config error: a docs_only pattern matches files under never_skip '$path':" >&2
    echo "$bad" >&2
    exit 1
  fi
done < <(yq '.never_skip[].path' "$cfg")

changed="${CI_CHANGED_FILES-$(git diff --name-only --no-renames "$base" HEAD)}"
echo "changed files:" >&2; echo "$changed" >&2
[ -n "$changed" ] || run "empty diff"
other="$(grep -vE "^($patterns)" <<< "$changed" || true)"
[ -z "$other" ] || run "non-docs change: $(head -1 <<< "$other")"
echo "rust=false"
echo "ci-rust-needed: docs-only change, skipping Rust jobs" >&2
