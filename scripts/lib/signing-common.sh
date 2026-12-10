# shellcheck shell=bash
# 签名脚本共用常量与小工具（T-0022）。只被 source，不单独执行；兼容 macOS 自带 bash 3.2。
# 使用方：scripts/make-signing-cert.sh、scripts/verify-signing-dr.sh、scripts/build-dmg.sh

# ---- 常量（命名约定见 spec/packaging.md「命名约定」；bundle id 永不更改）
CERT_NAME="TongChuanXiang Local Sign"
BUNDLE_ID="com.local.tongchuanxiang"
APP_DISPLAY_NAME="同传箱"
CERT_END_DATE="2036-12-31"        # 证书到期日（任务卡：长期证书到 2036）
LOGIN_KEYCHAIN="${PTT_KEYCHAIN:-$HOME/Library/Keychains/login.keychain-db}"
# 通用工具（say/warn/die/usage_err/临时文件清理等）见 lib/common.sh；须在 cd 之前被 source
# shellcheck source=lib/common.sh
. "$(dirname "${BASH_SOURCE[0]}")/common.sh"
ROOT="$PTT_ROOT"
# 签名状态（证书 SHA-1、口令文件、DR 基线、默认备份）统一放 <项目>/.secrets/signing（已被 git 忽略，不入库；清理/归档脚本不得删 .secrets/）
SIGN_STATE_DIR="${PTT_SIGN_STATE_DIR:-$ROOT/.secrets/signing}"
SHA1_FILE="$SIGN_STATE_DIR/cert-sha1.txt"
DR_BASELINE_FILE="$SIGN_STATE_DIR/dr-baseline.txt"
# 兼容：旧位置 .cache/signing 还有文件而新位置没有 → 只警告，不自动搬（避免悄悄动密钥相关文件）
if [ -z "${PTT_SIGN_STATE_DIR:-}" ] && [ ! -f "$SHA1_FILE" ] && [ -f "$ROOT/.cache/signing/cert-sha1.txt" ]; then
  printf '警告：签名状态仍在旧位置 %s ；请手动迁移：mkdir -p -m 700 %s && mv %s/* %s/\n' \
    "$ROOT/.cache/signing" "$SIGN_STATE_DIR" "$ROOT/.cache/signing" "$SIGN_STATE_DIR" >&2
fi

# DRY_RUN=1 时只打印将执行的命令；否则执行。参数按原样传给命令（打印时仅作展示）。
# MASK_SECRET 非空时，展示文本里的该字符串替换为 ****（避免口令进日志）；命令失败给出明确退出信息。
run() {
  local shown rc=0
  shown="$(printf '%q ' "$@")"
  if [ -n "${MASK_SECRET:-}" ]; then shown="${shown//$MASK_SECRET/****}"; fi
  if [ "${DRY_RUN:-1}" = "1" ]; then
    printf '  [dry-run] %s\n' "$shown"
    return 0
  fi
  printf '  + %s\n' "$shown"
  "$@" || rc=$?
  [ "$rc" -eq 0 ] || die "命令失败（退出码 ${rc}）：${1} ...。向上看它的报错；已创建的钥匙串条目不会自动回滚，重新运行本脚本是安全的（幂等）。"
}

require_macos() {
  [ "$(uname -s)" = "Darwin" ] || die "只支持 macOS（当前：$(uname -s)）。"
}

# 取指定名称证书的 SHA-1（大写十六进制，无冒号）；无则输出空。只读。
# 同名证书多于一份时返回码 2（避免签错）。
cert_sha1_in_keychain() {
  local out n
  out="$(security find-certificate -a -c "$CERT_NAME" -Z "$LOGIN_KEYCHAIN" 2>/dev/null | sed -n 's/^SHA-1 hash: //p')" || true
  n="$(printf '%s' "$out" | grep -c . || true)"
  if [ "$n" -gt 1 ]; then return 2; fi
  printf '%s' "$out"
}

normalize_sha1() { printf '%s' "$1" | tr -d ': ' | tr 'a-f' 'A-F'; }

# DR 文本规范化：去首尾空白，压缩连续空白；SHA-1 十六进制统一小写比较
normalize_dr() {
  printf '%s' "$1" | tr '\n' ' ' | sed -e 's/[[:space:]][[:space:]]*/ /g' -e 's/^ //' -e 's/ $//'
}

# 从 `codesign -d -r- <app>` 的合并输出里取 "designated => ..." 之后的内容
extract_dr() {
  printf '%s\n' "$1" | sed -n 's/^designated => //p' | head -n 1
}

# 产物身份硬校验（E2E-1）：`codesign -dv --verbose=4` 必须同时打印 `Identifier=<期望 id>` 与本机固定证书的
# `Authority=<证书名>`，且 `Info.plist` 的 `CFBundleIdentifier` 与之一致。任一不符返回 1 并打印实际值。
# 逐行精确比较，不做子串匹配：`com.local.tongchuanxiang.e2e.probe3` 含 `com.local.tongchuanxiang.e2e` 前缀，
# 子串匹配会把临时探针包当成 e2e 包放行。
# 用法：verify_bundle_identity <app> <期望 bundle id> <期望 authority>
verify_bundle_identity() {
  local app="$1" want_id="$2" want_auth="$3" plist info_id dv actual_id actual_auth
  plist="$app/Contents/Info.plist"
  if [ ! -f "$plist" ]; then
    warn "身份校验失败：$app 不是 .app（缺 Contents/Info.plist）"
    return 1
  fi
  info_id="$(plutil -extract CFBundleIdentifier raw -o - "$plist" 2>/dev/null || true)"
  if [ "$info_id" != "$want_id" ]; then
    warn "身份校验失败：Info.plist CFBundleIdentifier='${info_id}'，期望 '${want_id}'"
    return 1
  fi
  dv="$(codesign -dv --verbose=4 "$app" 2>&1 || true)"
  actual_id="$(printf '%s\n' "$dv" | sed -n 's/^Identifier=//p' | head -n 1)"
  if [ "$actual_id" != "$want_id" ]; then
    warn "身份校验失败：codesign Identifier='${actual_id}'，期望 '${want_id}'"
    return 1
  fi
  actual_auth="$(printf '%s\n' "$dv" | sed -n 's/^Authority=//p' | head -n 1)"
  if [ "$actual_auth" != "$want_auth" ]; then
    warn "身份校验失败：codesign Authority='${actual_auth:-<无>}'，期望 '${want_auth}'"
    return 1
  fi
  return 0
}

# 并行签 app 内的嵌套 Mach-O（build-dmg.sh 用）。
# 用法：sign_nested_parallel <app> <主可执行文件> <entitlements> <签名身份>    并发数 PTT_SIGN_JOBS（默认逻辑核数）
# 每个文件独立 `codesign --force`，互不依赖，顺序无关；只签 file 判定为 Mach-O 的文件（脚本/资源跳过）；主可执行文件另行最后签。
# 任何文件失败都记入失败清单，全部跑完后汇总（前 20 个）并返回 1；不做“未变化跳过”（宁可全签不漏签）。
_sign_batch() {
  local f
  for f in "$@"; do
    [ "$f" = "$SN_MAIN_EXEC" ] && continue
    file -b "$f" | grep -q 'Mach-O' || continue
    if codesign --force --timestamp=none --entitlements "$SN_ENT" -s "$SN_ID" "$f" >/dev/null 2>&1; then
      printf '.' >> "$SN_COUNT_LIST"
    else
      printf '%s\n' "$f" >> "$SN_FAIL_LIST"
    fi
  done
  return 0
}
export -f _sign_batch
sign_nested_parallel() {
  local app="$1" jobs
  SN_MAIN_EXEC="$2"; SN_ENT="$3"; SN_ID="$4"
  jobs="${PTT_SIGN_JOBS:-$(sysctl -n hw.ncpu 2>/dev/null || echo 4)}"
  case "$jobs" in ''|*[!0-9]*|0) jobs=4 ;; esac
  make_tmp_file SN_FAIL_LIST
  make_tmp_file SN_COUNT_LIST
  export SN_MAIN_EXEC SN_ENT SN_ID SN_FAIL_LIST SN_COUNT_LIST
  say "  并行签嵌套 Mach-O（${jobs} 路）…"
  find "$app/Contents/Frameworks" "$app/Contents/Resources" "$app/Contents/MacOS" -type f \( -name '*.dylib' -o -name '*.so' -o -perm -u+x \) -print0 2>/dev/null \
    | xargs -0 -n 24 -P "$jobs" bash -c '_sign_batch "$@"' _ || true
  SIGNED_N="$(wc -c < "$SN_COUNT_LIST" | tr -d ' ')"
  if [ -s "$SN_FAIL_LIST" ]; then
    warn "以下 $(wc -l < "$SN_FAIL_LIST" | tr -d ' ') 个文件签名失败（前 20 个）："
    head -n 20 "$SN_FAIL_LIST" >&2
    warn "嵌套 Mach-O 签名失败（成功 ${SIGNED_N} 个）。下一步：手动 codesign --force -s <身份> <上面的文件> 看具体错误，修好后重跑 build-dmg.sh。"
    return 1
  fi
  say "  已签嵌套 Mach-O ${SIGNED_N} 个"
}
