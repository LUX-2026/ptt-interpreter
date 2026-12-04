#!/usr/bin/env bash
# Usage: bash scripts/release-notes.sh <version>
# Print the CHANGELOG.md section for <version> (the lines under "## [<version>] - <date>").
# Fails if the section is missing or empty, so a release cannot ship without notes.
set -euo pipefail
version="${1:?usage: release-notes.sh <version>}"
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
printf '%s\n' "$notes"
