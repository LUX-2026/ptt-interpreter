#!/usr/bin/env bash
# 校验 .cache/models/ 中的模型包与 spec/models-manifest.json 的 sha256 是否一致（只读，不下载、不联网）
# 用法：bash scripts/verify-models.sh [--allow-empty] [--profile recommended|minimal] [--required-only] [--help]    环境变量：MODELS_DIR=.cache/models  MANIFEST=spec/models-manifest.json
# 清单无 sha256 的项跳过；requires_arch 与本机真实架构不符的项跳过（如 Intel 机不校验 Qwen3-TTS）；.part 半截文件不算已就绪。
#   --profile P      只校验 `profiles.P.slots` 的成员（推荐包门禁用：非成员如 tts_fixed/Kokoro、driver
#                    不随包，其缺失/未校验不阻断）。
#   --required-only  等价于 `--profile recommended`（保留旧调用方）。
#   缺省行为不变：仍校验全部条目以免破坏其它调用方。
#   全部条目都被跳过（一个也没校验）不算通过：警告并退出 2；明知如此（如全是未确认项的新清单）加 --allow-empty 才退出 0。
# 退出码：0 至少校验了一项且全部通过（并打印通过/跳过计数；--allow-empty 时允许 0 项）；1 有缺失或不符；
#   2 用法错误/缺依赖/清单问题/一个也没校验。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
# shellcheck source=lib/model-plan.sh
. "$(dirname "$0")/lib/model-plan.sh"
enter_root
ALLOW_EMPTY=0
ONLY_MEMBERS=0
PROFILE="recommended"
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --allow-empty) ALLOW_EMPTY=1 ;;
    --required-only) ONLY_MEMBERS=1; PROFILE="recommended" ;;
    --profile)
      shift
      [ $# -gt 0 ] || usage_err "--profile 需要取值（recommended|minimal）"
      PROFILE="$1"; ONLY_MEMBERS=1 ;;
    --profile=*) PROFILE="${1#--profile=}"; ONLY_MEMBERS=1 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
need_cmd jq "brew install jq"
need_cmd shasum
MANIFEST="${MANIFEST:-spec/models-manifest.json}"; DIR="${MODELS_DIR:-.cache/models}"
MODEL_PLAN_MANIFEST="$MANIFEST"
[[ -f "$MANIFEST" ]] || need_user "找不到清单 ${MANIFEST}（检查 MANIFEST 环境变量或 git checkout -- spec/models-manifest.json）"
MEMBERS=""
if [[ "$ONLY_MEMBERS" -eq 1 ]]; then
  MEMBERS="$(model_plan_members "$PROFILE")" || need_user "清单 $MANIFEST 的计划 $PROFILE 解析失败"
fi
# 先把清单读进变量：process substitution 里 jq 失败不会被 set -e/pipefail 发现，会变成“空校验也通过”
# 空字段一律用 "-" 占位：read 用 tab 分隔时连续 tab 会被合并，空字段会让后面的列错位
# 第 5、6 列供压缩包型条目（X-14）检查解压目录：目录名 = name 首词，标志文件逗号分隔
rows="$(jq -r '.models[] | [.id, (.sha256 // "-"), (.requires_arch // "-"), (.urls | [.modelscope, .official, .github, .huggingface] | map(select(. != null)) | .[0] // "-"), ((.name // "-") | split(" ")[0]), ((.marker_files // []) | if length == 0 then "-" else join(",") end), ((.size_bytes // "-") | tostring)] | @tsv' "$MANIFEST")" \
  || need_user "清单 $MANIFEST 不是有效 JSON"
[[ -n "$rows" ]] || need_user "清单 $MANIFEST 没有 models 条目"
NATIVE_ARCH="$(native_arch)"
bad=0; passed=0; skipped=0
# 目录齐全：非空且 marker_files 全部存在（与 fetch-models.sh 的 dir_ready 同口径）
dir_ready() {
  local d="$1" m
  [[ -d "$d" && -n "$(ls -A "$d" 2>/dev/null)" ]] || return 1
  if [[ "$2" != "-" ]]; then
    for m in ${2//,/ }; do [[ -f "$d/$m" ]] || return 1; done
  fi
  return 0
}
while IFS=$'\t' read -r id want arch url dname markers size; do
  if [[ "$ONLY_MEMBERS" -eq 1 ]] && ! grep -qx "$id" <<< "$MEMBERS"; then echo "- $id 不在 $PROFILE 计划内（--profile/--required-only），跳过"; skipped=$((skipped+1)); continue; fi
  if [[ "$want" == "-" ]]; then echo "- $id 清单无 sha256，跳过"; skipped=$((skipped+1)); continue; fi
  if [[ "$arch" != "-" && "$arch" != "$NATIVE_ARCH" ]]; then echo "- $id 仅 ${arch}，本机 ${NATIVE_ARCH}，跳过"; skipped=$((skipped+1)); continue; fi
  if [[ "$url" == "-" ]]; then echo "✗ $id 清单没有任何下载地址"; bad=1; continue; fi
  f="$DIR/$(basename "$url")"
  dirsize=""
  if [[ -d "$f" && -f "$f/model.safetensors" ]]; then
    # 目录型模型只哈希主权重，目录总体积另核对清单 size_bytes（与 packaging-readiness 同判据 dir_bytes：文件字节总和，忽略 .cache/）
    [[ "$size" != "-" ]] && dirsize="$(dir_bytes "$f")"
    f="$f/model.safetensors"
  fi
  if [[ ! -f "$f" ]]; then echo "✗ $id 缺失：$f"; bad=1; continue; fi
  got=$(shasum -a 256 "$f" | awk '{print $1}')
  if [[ "$got" != "$want" ]]; then echo "✗ $id sha256 不符"; bad=1; continue; fi
  if [[ -n "$dirsize" && "$dirsize" != "$size" ]]; then echo "✗ $id 目录体积 ${dirsize} ≠ 清单 size_bytes ${size}（文件总和，忽略 .cache/；清单滞后则核对上游后改 spec/models-manifest.json，否则 bash scripts/fetch-models.sh）"; bad=1; continue; fi
  # 压缩包型：归档校验通过还须已解压到 DIR/<name>（应用只认解压目录；X-14）
  if [[ "$f" == *.tar.bz2 ]] && ! dir_ready "$DIR/$dname" "$markers"; then
    echo "✗ $id 归档已校验但未解压到 $DIR/${dname}（下一步：bash scripts/fetch-models.sh 会幂等解压）"; bad=1; continue
  fi
  echo "✓ $id"; passed=$((passed+1))
done <<EOF
$rows
EOF
echo "校验：通过 ${passed}，跳过 $skipped$([[ $bad -ne 0 ]] && echo '，有失败')"
if [[ $bad -ne 0 ]]; then echo "下一步：bash scripts/fetch-models.sh（缺失会补下，不符会重下）" >&2; fi
if [[ $bad -eq 0 && $passed -eq 0 && $ALLOW_EMPTY -ne 1 ]]; then
  warn "没有任何条目被校验（全部被跳过：清单 sha256 为空或架构不符），这不是“通过”。下一步：确认清单条目的 sha256，或明知如此时加 --allow-empty"
  exit 2
fi
exit $bad
