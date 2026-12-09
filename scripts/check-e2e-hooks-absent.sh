#!/usr/bin/env bash
# 用法: bash scripts/check-e2e-hooks-absent.sh <二进制或 .app 目录>... [--help]
#
# 断言“发布产物不含 e2e 测试钩子”（spec/ipc/18-e2e-hooks.md）：只在 --features e2e-hooks 下编译的钩子会把环境变量名
# （PTT_E2E_SINK / PTT_E2E_CTRL / PTT_E2E_MIC_WAV / PTT_E2E_TRANSLATE_MAP / PTT_E2E_PERM_OVERRIDE）编进二进制；缺省构建是空实现，二进制里一个都不该有。
# 参数可以是 Mach-O 可执行文件，也可以是 .app（取 Contents/MacOS/ 下的所有文件）。
# build-dmg.sh 在构建后自动调用本脚本检查发布 .app；e2e 构建（e2e-setup.sh）的产物含钩子是预期的，不要对它跑本脚本。
# 退出码：0 都不含；1 发现钩子（输出命中的文件与变量名）；2 用法错误/路径不存在。
#
# 为什么只查 PTT_E2E_[A-Z_]* 而不查 `PTT_E2E=`：2026-11-25 出包后对发布二进制跑 strings，每个架构切片各命中 1 处 `PTT_E2E=1`，
# 逐字节定位（grep -a -b -o + dd）确认来自 apps/desktop/src-tauri/src/ipc_events.rs 的文档注释（“仅在 e2e 钩子开启（PTT_E2E=1）时发送”）——
# 该注释被 tauri-specta 的 Type 派生保留、编入二进制用于导出 bindings 文档，属预期行为；上面这些功能钩子变量名一个都不在发布产物里，
# 且缺省构建 enabled() 恒 false（单测 default_build_has_no_hooks 保证）。把判据收紧成 `PTT_E2E=` 会因这段文档注释必然误红。
set -uo pipefail
. "$(dirname "$0")/lib/common.sh"
FILES=""
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    -*) usage_err "未知参数：$a" ;;
    *)
      if [ -d "$a/Contents/MacOS" ]; then FILES="$FILES
$(find "$a/Contents/MacOS" -type f)"
      elif [ -f "$a" ]; then FILES="$FILES
$a"
      else usage_err "路径不存在：$a"; fi ;;
  esac
done
[ -n "$(printf '%s' "$FILES" | tr -d '\n')" ] || usage_err "需要至少一个二进制或 .app 路径"
BAD=0
while IFS= read -r f; do
  [ -n "$f" ] || continue
  hit="$(grep -a -o 'PTT_E2E_[A-Z_]*' "$f" 2>/dev/null | sort -u | tr '\n' ' ' || true)"
  if [ -n "$hit" ]; then
    printf '失败：%s 含 e2e 钩子标识：%s\n' "$f" "$hit" >&2
    BAD=1
  fi
done <<EOF
$FILES
EOF
if [ "$BAD" = 1 ]; then
  say "下一步：发布构建不得带 --features e2e-hooks；确认没有给 tauri build/cargo build 传该特性，且没有用 e2e-setup.sh 的产物（.cache/e2e-app）打包。"
  exit 1
fi
say "通过：产物不含 e2e 测试钩子。"
