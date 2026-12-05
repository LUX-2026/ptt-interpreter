#!/usr/bin/env bash
# Usage: bash scripts/ci-changed-groups.sh <base-sha>
# Prints "rust=<bool>" and "frontend=<bool>" on stdout (for $GITHUB_OUTPUT); diagnostics go to stderr.
# rust=false only when every file changed since <base-sha> matches a docs_only pattern in .github/ci-paths.yml.
# frontend=false only when no changed file matches a frontend_paths pattern in the same file.
# Any doubt (yq or the config missing, empty pattern list, empty or unreadable diff) means true.
# Test hooks: CI_PATHS_FILE overrides the config path, CI_CHANGED_FILES replaces the git diff.
set -euo pipefail
base="${1:?usage: ci-changed-groups.sh <base-sha>}"
cfg="${CI_PATHS_FILE:-.github/ci-paths.yml}"

both() { echo "rust=true"; echo "frontend=true"; echo "ci-changed-groups: running all jobs ($1)" >&2; exit 0; }

command -v yq >/dev/null || both "yq not found"
[ -f "$cfg" ] || both "$cfg not found"
docs_patterns="$(yq '.docs_only[].pattern' "$cfg" | paste -sd'|' - || true)"
front_patterns="$(yq '.frontend_paths[].pattern' "$cfg" | paste -sd'|' - || true)"
[ -n "$docs_patterns" ] || both "no docs_only patterns"
[ -n "$front_patterns" ] || both "no frontend_paths patterns"

# Guard: a docs_only pattern must never match a tracked file under a never_skip path.
while IFS= read -r path; do
  [ -n "$path" ] || continue
  bad="$(git ls-files -- "$path" | grep -E "^($docs_patterns)" | head -3 || true)"
  if [ -n "$bad" ]; then
    echo "ci-changed-groups: config error: a docs_only pattern matches files under never_skip '$path':" >&2
    echo "$bad" >&2
    exit 1
  fi
done < <(yq '.never_skip[].path' "$cfg")

changed="${CI_CHANGED_FILES-$(git diff --name-only --no-renames "$base" HEAD)}"
echo "changed files:" >&2; echo "$changed" >&2
[ -n "$changed" ] || both "empty diff"

if grep -vE "^($docs_patterns)" <<< "$changed" | grep -q .; then
  rust=true
else
  rust=false
  echo "ci-changed-groups: docs-only change, skipping Rust jobs" >&2
fi

if grep -qE "^($front_patterns)" <<< "$changed"; then
  frontend=true
else
  frontend=false
  echo "ci-changed-groups: no frontend paths changed, skipping the frontend job" >&2
fi

echo "rust=$rust"
echo "frontend=$frontend"
