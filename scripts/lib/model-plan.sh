#!/usr/bin/env bash
# 模型计划字面量展开（spec §5.2）：只读 spec/models-manifest.json 的 profiles.*.slots。
# 不做档位 / 架构 / 就绪 / 来源判断，也不按 delivery / core / purpose 选成员——这些由 Rust 计划解析器负责。
#
# 被脚本 source：
#   . scripts/lib/model-plan.sh
#   model_plan_members recommended      # 成员 id，一行一个（槽顺序）
#   model_plan_members_json recommended # 成员 id 的 JSON 数组（jq --argjson 用）
#   model_plan_bytes recommended        # 唯一成员 size_bytes 合计
# 也可直接执行：
#   MANIFEST=spec/models-manifest.json bash scripts/lib/model-plan.sh members recommended
#
# 清单路径优先级：MODEL_PLAN_MANIFEST > MANIFEST > MODELS_MANIFEST > spec/models-manifest.json。
set -euo pipefail

model_plan_manifest() {
  printf '%s\n' "${MODEL_PLAN_MANIFEST:-${MANIFEST:-${MODELS_MANIFEST:-spec/models-manifest.json}}}"
}

model_plan_members() {
  local profile="${1:?需要 profile（recommended|minimal）}"
  jq -er --arg p "$profile" '.profiles[$p].slots[]' "$(model_plan_manifest)"
}

model_plan_members_json() {
  local profile="${1:?需要 profile（recommended|minimal）}"
  model_plan_members "$profile" | jq -R . | jq -s .
}

model_plan_bytes() {
  local profile="${1:?需要 profile（recommended|minimal）}"
  jq -er --arg p "$profile" '
    (.models | map({key: .id, value: (.size_bytes // 0)}) | from_entries) as $size
    | [.profiles[$p].slots[]] | unique | map($size[.] // 0) | add // 0
  ' "$(model_plan_manifest)"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  case "${1:-}" in
    members) model_plan_members "${2:?需要 profile（recommended|minimal）}" ;;
    bytes) model_plan_bytes "${2:?需要 profile（recommended|minimal）}" ;;
    *)
      echo "用法: $0 {members|bytes} <recommended|minimal>（清单路径用 MANIFEST 或 MODEL_PLAN_MANIFEST）" >&2
      exit 2
      ;;
  esac
fi
