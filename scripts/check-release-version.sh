#!/usr/bin/env bash
# Usage: bash scripts/check-release-version.sh <version>
# The release version must match every place that carries it, and CHANGELOG.md must have notes for it.
set -euo pipefail
version="${1:?usage: check-release-version.sh <version>}"
root="$(cd "$(dirname "$0")/.." && pwd)"
fail=0
check() { # <label> <actual>
  if [ "$2" != "$version" ]; then echo "version mismatch: $1 is '$2', expected '$version'" >&2; fail=1; fi
}
check "Cargo.toml [workspace.package]" "$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)"
check "tauri.conf.json" "$(jq -r .version "$root/apps/desktop/src-tauri/tauri.conf.json")"
check "apps/desktop/package.json" "$(jq -r .version "$root/apps/desktop/package.json")"
bash "$root/scripts/release-notes.sh" "$version" >/dev/null || fail=1
[ "$fail" = 0 ] && echo "release version $version is consistent"
exit "$fail"
