#!/usr/bin/env bash
# Usage: bash scripts/release-notes.sh <version> [--summary]
# Print the CHANGELOG.md section for <version> (the lines under "## [<version>] - <date>").
# Fails if the section is missing or empty, so a release cannot ship without notes.
# --summary prints at most three change bullets for the release page; when the section
# has no bullets it falls back to the first three non-empty, non-heading lines.
set -euo pipefail
version="${1:?usage: release-notes.sh <version> [--summary]}"
mode="full"
case "${2:-}" in
  "") : ;;
  --summary) mode="summary" ;;
  *) echo "unknown option: $2" >&2; exit 2 ;;
esac
root="$(cd "$(dirname "$0")/.." && pwd)"
notes="$(awk -v v="$version" '
  $0 ~ "^## \\[" v "\\]" { found = 1; next }
  found && /^## \[/ { exit }
  found { print }
' "$root/CHANGELOG.md")"
if [ -z "$(printf '%s' "$notes" | tr -d '[:space:]')" ]; then
  echo "CHANGELOG.md has no notes for version $version. Add a '## [$version] - YYYY-MM-DD' section." >&2
  exit 1
fi
if [ "$mode" = "summary" ]; then
  summary="$(printf '%s\n' "$notes" | grep -E '^[[:space:]]*[-*][[:space:]]' | head -n 3 || true)"
  if [ -z "$summary" ]; then
    summary="$(printf '%s\n' "$notes" | grep -vE '^[[:space:]]*(#|[[:space:]]*$)' | head -n 3 || true)"
  fi
  printf '%s\n' "$summary"
  exit 0
fi
printf '%s\n' "$notes"
