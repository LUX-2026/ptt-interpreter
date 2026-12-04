#!/usr/bin/env bash
# 平台隔离与依赖方向检查（spec/platform-abstraction.md §1、spec/engineering.md §1「依赖方向」）
# 1) 业务 crate（crates/* 中除 platform、platform-* 外的全部，自动发现，新增 crate 无需改本脚本）
#    不得出现 cfg(target_os…) 与平台依赖
# 2) 业务 crate 不得依赖 ptt-platform-*、tauri*；实现 crate 之间不得互相依赖（只能依赖 ptt-core、ptt-platform）
# 3) platform-* 只能依赖 ptt-platform（及第三方），不得依赖业务 crate
# 4) 前端不得判断平台（navigator.platform / userAgent），读 platform_caps
# 5) 应用层 apps/desktop/src-tauri/src（env PTT_ISOLATION_APP_SRC 可覆盖，供测试）：平台条件编译
#    （cfg(target_os…)/cfg(windows)/target_vendor）与平台 crate/插件/系统框架引用（ptt_platform_macos|windows、
#    tauri_plugin_macos、tauri_nspanel、objc2、core_foundation、coreaudio）只允许出现在工厂 src/platform.rs。
#    豁免仅此一个文件；注释行（// /// //!）不计入。未查 cfg(unix)：它只用于 POSIX 权限位与仅 Unix 的测试
#    （composition/、voice/packs.rs、ipc_settings.rs 等），不属于平台 API 隔离。
# 用法：bash scripts/check-platform-isolation.sh [--help]    只读、不联网。
# 退出码：0 通过；1 发现违规（输出 FAIL: 行）；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
[[ -d crates ]] || need_user "找不到 crates/ 目录（在仓库根的副本里运行？）"
fail=0
bad(){ echo "FAIL: $*" >&2; fail=1; }

PLAT_RE='core-foundation|coreaudio|objc2|^windows|windows-sys|^winapi|^alsa|^pulse|^libpulse'
deps_of(){ grep -oE '^ptt-[a-z0-9-]+' "$1/Cargo.toml" 2>/dev/null | sort -u || true; }

BIZ=()
PLATFORMS=()
for d in crates/*/; do
  c=$(basename "$d")
  case "$c" in
    platform) ;;
    platform-*) PLATFORMS+=("$c") ;;
    *) BIZ+=("$c") ;;
  esac
done

for c in ${BIZ[@]+"${BIZ[@]}"}; do
  d="crates/$c"
  if grep -rnE 'cfg\((target_os|windows|unix|target_vendor)|target_os[[:space:]]*=' "$d/src" 2>/dev/null; then bad "$c 出现平台条件编译"; fi
  if grep -nE "$PLAT_RE" "$d/Cargo.toml"; then bad "$c 的 Cargo.toml 含平台依赖"; fi
  for dep in $(deps_of "$d"); do
    case "$dep" in
      ptt-core|ptt-platform) ;;
      ptt-platform-*) bad "$c 依赖了 ${dep}（业务 crate 只能依赖 ptt-platform 的 trait）" ;;
      "ptt-$c") ;;
      *) [[ "$c" == "core" ]] && bad "core 不得依赖实现 crate：${dep}" || bad "$c 依赖了 ${dep}（实现 crate 之间不得互相依赖，经 core 编排）" ;;
    esac
  done
  if grep -nE '^tauri' "$d/Cargo.toml"; then bad "$c 不得依赖 tauri（只有 app 可以）"; fi
done

for p in ${PLATFORMS[@]+"${PLATFORMS[@]}"}; do
  for dep in $(deps_of "crates/$p"); do
    [[ "$dep" == "ptt-platform" || "$dep" == "ptt-$p" ]] || bad "$p 依赖了 ${dep}（platform-* 只能依赖 ptt-platform）"
  done
done

if [[ -d apps/desktop/src ]] && grep -rnE 'navigator\.(platform|userAgent)' apps/desktop/src 2>/dev/null; then
  bad "前端出现平台判断，请改读 platform_caps"
fi

APP_SRC="${PTT_ISOLATION_APP_SRC:-apps/desktop/src-tauri/src}"
# cfg 组合（B447）：cfg(not(windows))、cfg(any(unix, windows))、cfg(all(...)) 等嵌套写法同样视为平台条件
APP_RE='cfg!?\(.*(target_os|windows|target_vendor)|target_os[[:space:]]*=|ptt_platform_(macos|windows)|tauri_plugin_macos|tauri_nspanel|objc2|core_foundation|coreaudio'
if [[ -d "$APP_SRC" ]]; then
  app_hits="$(grep -rnE "$APP_RE" "$APP_SRC" --include='*.rs' 2>/dev/null | grep -vE '^[^:]+:[0-9]+:[[:space:]]*//' | grep -vF "$APP_SRC/platform.rs:" || true)"
  if [[ -n "$app_hits" ]]; then printf '%s\n' "$app_hits" >&2; bad "应用层出现平台条件编译或平台 API（只允许 $APP_SRC/platform.rs 工厂；把装配移入工厂，speak/ 等只依赖 ptt_platform trait）"; fi
else
  bad "找不到应用层源码目录 ${APP_SRC}（在仓库根运行，或设 PTT_ISOLATION_APP_SRC）"
fi

if [[ $fail -ne 0 ]]; then echo "平台隔离检查失败" >&2; exit 1; fi
echo "平台隔离检查通过（业务 crate：${BIZ[*]-}；应用层：${APP_SRC}）"
