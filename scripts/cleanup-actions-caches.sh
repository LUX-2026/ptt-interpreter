#!/usr/bin/env bash
# Usage: GH_TOKEN=... REPO=owner/repo [DRY_RUN=1] bash scripts/cleanup-actions-caches.sh
#
# Prunes the repository's Actions caches so the 10 GiB quota is not consumed by entries nothing can restore:
#   1. deletes caches whose ref is no longer live (closed PRs, deleted branches, deleted tags);
#   2. for live refs, keeps only the newest generation per (ref, key) and deletes the older ones
#      (keys are ref-scoped, so a PR's cache never shadows main's);
#   3. reports before/after usage and fails when usage stays above 90% of the quota after cleanup.
#
# Live refs: refs/heads/<existing branch>, refs/pull/<open PR>/{merge,head}, refs/tags/<existing tag>.
# A PR's cache lives under refs/pull/<n>/merge; head is kept too because some events save there.
# DRY_RUN=1 prints the deletion plan and the projected usage without issuing any DELETE.
set -euo pipefail

repo="${REPO:-${GITHUB_REPOSITORY:-}}"
if [ -z "$repo" ]; then
  echo "REPO (or GITHUB_REPOSITORY) is required" >&2
  exit 2
fi
for tool in gh jq; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "$tool is required" >&2
    exit 2
  fi
done

dry_run="${DRY_RUN:-0}"
quota=$((10 * 1024 * 1024 * 1024))
warn_at=$((quota * 80 / 100))
fail_at=$((quota * 90 / 100))

tmpdir="$(mktemp -d)"
trap 'rm -r "$tmpdir"' EXIT
summary_path="${GITHUB_STEP_SUMMARY:-}"

summary() {
  printf '%s\n' "$*"
  if [ -n "$summary_path" ]; then
    printf '%s\n' "$*" >> "$summary_path"
  fi
}
gib() { awk -v b="${1:-0}" 'BEGIN { printf "%.2f GiB", b / 1073741824 }'; }
pct() { awk -v b="${1:-0}" -v q="$quota" 'BEGIN { printf "%.1f%%", b * 100 / q }'; }

# --- enumerate live refs ------------------------------------------------------------------------------
: > "$tmpdir/live-refs.txt"

collect_refs() {
  path="$1"
  filter="$2"
  sep='?'
  case "$path" in
    *\?*) sep='&' ;;
  esac
  page=1
  while :; do
    resp="$(gh api "${path}${sep}per_page=100&page=${page}")"
    jq -r "$filter" <<< "$resp" >> "$tmpdir/live-refs.txt"
    count="$(jq 'if type == "array" then length else 0 end' <<< "$resp")"
    if [ "$count" -lt 100 ]; then
      break
    fi
    page=$((page + 1))
    if [ "$page" -gt 200 ]; then
      echo "ref list pagination did not terminate for $path" >&2
      return 1
    fi
  done
}

collect_refs "repos/$repo/branches" \
  '.[]? | select(.name != null and .name != "") | "refs/heads/\(.name)"'
collect_refs "repos/$repo/pulls?state=open" \
  '.[]? | select(.number != null) | ("refs/pull/\(.number)/merge", "refs/pull/\(.number)/head")'
collect_refs "repos/$repo/tags" \
  '.[]? | select(.name != null and .name != "") | "refs/tags/\(.name)"'

# --- enumerate every cache (paginated) ----------------------------------------------------------------
: > "$tmpdir/caches.ndjson"
page=1
while :; do
  resp="$(gh api "repos/$repo/actions/caches?per_page=100&page=$page")"
  jq -c '(.actions_caches // [])[]?' <<< "$resp" >> "$tmpdir/caches.ndjson"
  count="$(jq '(.actions_caches // []) | length' <<< "$resp")"
  if [ "$count" -lt 100 ]; then
    break
  fi
  page=$((page + 1))
  if [ "$page" -gt 500 ]; then
    echo "cache list pagination did not terminate" >&2
    exit 1
  fi
done
jq -s '.' "$tmpdir/caches.ndjson" > "$tmpdir/caches.json"

usage="$(gh api "repos/$repo/actions/cache/usage")"
before_bytes="$(jq '(.active_caches_size_in_bytes // 0) | tonumber' <<< "$usage")"
before_count="$(jq '(.active_caches_count // 0) | tonumber' <<< "$usage")"

# --- compute the deletion plan ------------------------------------------------------------------------
# Dead refs go first. For live refs, sort each (ref, key) group by creation time and drop every entry
# except the newest, so a live ref always keeps its newest generation even when its ref is the only live one.
plan="$tmpdir/plan.tsv"
jq -r --rawfile live "$tmpdir/live-refs.txt" '
  ($live | split("\n") | map(select(length > 0))) as $live_refs
  | [ .[] | ((.ref // "") as $ref | . + {is_live: (($live_refs | index($ref)) != null)}) ] as $annotated
  | (
      [ $annotated[] | select(.is_live != true) | . + {reason: "dead-ref"} ]
      + (
          [ $annotated[] | select(.is_live == true) ]
          | group_by([.ref, (.key // "")])
          | map(sort_by((.created_at // ""), (.id // 0)) | .[0:((length) - 1)][])
          | map(. + {reason: "superseded"})
        )
    )
  | map(select(.id != null))
  | unique_by(.id)
  | sort_by((.ref // ""), (.key // ""), (.created_at // ""), (.id // 0))
  | .[]
  | [ .id, (.size_in_bytes // 0), (.ref // ""), (.key // ""), (.created_at // ""), .reason ]
  | @tsv
' "$tmpdir/caches.json" > "$plan"

planned_count="$(wc -l < "$plan" | tr -d ' ')"
planned_bytes="$(awk -F '\t' '{ total += $2 } END { printf "%.0f\n", total }' "$plan")"

# --- execute (or preview) the plan ---------------------------------------------------------------------
: > "$tmpdir/table.md"
printf '| Ref | Key | Created | Size | Reason |\n| --- | --- | --- | --- | --- |\n' > "$tmpdir/table.md"
deleted_count=0
deleted_bytes=0
failed=0
while IFS=$'\t' read -r id size ref key created reason; do
  if [ -z "$id" ]; then
    continue
  fi
  printf '| %s | %s | %s | %s | %s |\n' \
    "${ref//|/\\|}" "${key//|/\\|}" "$created" "$(gib "$size")" "$reason" >> "$tmpdir/table.md"
  if [ "$dry_run" = "1" ]; then
    echo "DRY RUN: would delete cache $id (ref=$ref key=$key, $(gib "$size"), $reason)"
  elif gh api -X DELETE "repos/$repo/actions/caches/$id" >/dev/null 2>&1; then
    echo "deleted cache $id (ref=$ref key=$key, $(gib "$size"), $reason)"
    deleted_count=$((deleted_count + 1))
    deleted_bytes=$((deleted_bytes + size))
  else
    echo "::warning::could not delete cache $id (ref=$ref key=$key, $reason)"
    failed=$((failed + 1))
  fi
done < "$plan"

# --- report usage -------------------------------------------------------------------------------------
if [ "$dry_run" = "1" ]; then
  after_bytes=$((before_bytes - planned_bytes))
  after_count=$((before_count - planned_count))
  if [ "$after_bytes" -lt 0 ]; then after_bytes=0; fi
  if [ "$after_count" -lt 0 ]; then after_count=0; fi
else
  # The usage endpoint can lag behind the deletes; poll briefly for it to converge to the expected size.
  expected=$((before_bytes - deleted_bytes))
  if [ "$expected" -lt 0 ]; then expected=0; fi
  attempt=0
  while :; do
    usage="$(gh api "repos/$repo/actions/cache/usage")"
    after_bytes="$(jq '(.active_caches_size_in_bytes // 0) | tonumber' <<< "$usage")"
    after_count="$(jq '(.active_caches_count // 0) | tonumber' <<< "$usage")"
    if [ "$after_bytes" -le "$expected" ] || [ "$attempt" -ge 6 ]; then
      break
    fi
    attempt=$((attempt + 1))
    sleep 5
  done
fi

summary ""
summary "## Actions cache cleanup"
summary ""
summary "- Before: $(gib "$before_bytes") in $before_count caches ($(pct "$before_bytes") of the 10 GiB quota)"
if [ "$dry_run" = "1" ]; then
  summary "- Would delete: $(gib "$planned_bytes") in $planned_count caches"
  summary "- After (projected): $(gib "$after_bytes") in $after_count caches ($(pct "$after_bytes") of the 10 GiB quota)"
else
  summary "- Deleted: $(gib "$deleted_bytes") in $deleted_count caches"
  summary "- After: $(gib "$after_bytes") in $after_count caches ($(pct "$after_bytes") of the 10 GiB quota)"
fi
summary "- Thresholds: warn at 80% ($(gib "$warn_at")), fail above 90% ($(gib "$fail_at"))"
if [ "$failed" -gt 0 ]; then
  summary "- Deletion failures: $failed (see the warnings in the job log)"
fi
summary ""
if [ "$planned_count" -gt 0 ]; then
  if [ "$dry_run" = "1" ]; then
    summary "<details><summary>Deletion plan ($planned_count)</summary>"
  else
    summary "<details><summary>Deleted caches ($planned_count)</summary>"
  fi
  summary ""
  while IFS= read -r line; do
    summary "$line"
  done < "$tmpdir/table.md"
  summary ""
  summary "</details>"
else
  summary "No caches to delete."
fi
summary ""

if [ "$after_bytes" -gt "$fail_at" ]; then
  if [ "$dry_run" = "1" ]; then
    echo "::warning::Actions cache usage would remain $(gib "$after_bytes") ($(pct "$after_bytes")), above the 90% limit"
    summary "**Warning:** a real run would fail: projected usage is above 90% of the quota."
  else
    echo "::error::Actions cache usage is $(gib "$after_bytes") ($(pct "$after_bytes")), above the 90% limit ($(gib "$fail_at")) after cleanup"
    summary "**Result: FAILED** — usage is still above 90% of the quota after cleanup."
    exit 1
  fi
elif [ "$after_bytes" -ge "$warn_at" ]; then
  echo "::warning::Actions cache usage is $(gib "$after_bytes") ($(pct "$after_bytes")), at or above the 80% warning threshold"
fi

echo "Actions cache cleanup done: $(gib "$after_bytes") in $after_count caches ($(pct "$after_bytes") of the 10 GiB quota)"
