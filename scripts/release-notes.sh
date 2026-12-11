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
  printf '%s\n' "$notes" | awk '
    /^[[:space:]]*[-*][[:space:]]/ { if (bullets < 3) { print; bullets++ }; next }
    { if ($0 !~ /^[[:space:]]*(#|[[:space:]]*$)/) prose[++lines] = $0 }
    END {
      if (bullets > 0) exit
      for (i = 1; i <= lines && i <= 3; i++) print prose[i]
    }'
  exit 0
fi
printf '%s\n' "$notes"
