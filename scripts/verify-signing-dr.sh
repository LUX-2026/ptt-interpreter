#!/usr/bin/env bash
# 用法: bash scripts/verify-signing-dr.sh (--record | --check | --selftest) [--app PATH] [--dry-run] [--help]
#
# 校验“重装后 designated requirement（DR）不变”——TCC 授权跨重装保留的前提（T-0022 验收）。
#   --record   读取已安装 app 的 DR，作为基线写入 .secrets/signing/dr-baseline.txt（第 1 次安装后做一次）。
#   --check    读取当前 DR 与基线逐字比对；一致退出 0，不一致退出 1 并给出差异与处理办法。
#              验收做法：第 1 次安装后 --record；重新构建并覆盖安装两次，每次后 --check，两次都通过才算验收。
#   --selftest 只用合成数据测试本脚本的比对逻辑，不需要证书/app（可离线空跑）。
#   --app PATH 指定 .app（默认 /Applications/同传箱.app）。
#   --dry-run  只打印将执行的命令，不读 app、不写基线。
# 额外检查：DR 必须含 identifier "com.local.tongchuanxiang"，且含 certificate leaf = H"<固定证书 SHA-1>"；
#   若 DR 含 cdhash（说明是 ad-hoc 签名），直接判失败——ad-hoc 每次构建 cdhash 都变，授权必丢。
# 失败时：无证书/无基线/app 不存在，脚本会写明下一步（make-signing-cert.sh、build-dmg.sh、--record）。
# 只读命令：codesign -d、security find-certificate；--record 才写基线文件（已有基线会先备份为 .bak，不会静默丢失）。
# 退出码：0 通过；1 DR 不合格/不一致/缺 app 或基线；2 用法错误。兼容 bash 3.2。
set -euo pipefail
# shellcheck source=lib/signing-common.sh
. "$(dirname "$0")/lib/signing-common.sh"

MODE=""
APP="/Applications/$APP_DISPLAY_NAME.app"
DRY_RUN=0
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --record|--check|--selftest) MODE="${1#--}" ;;
    --app) shift; [ $# -gt 0 ] || usage_err "--app 需要参数"; APP="$1" ;;
    --dry-run) DRY_RUN=1 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
[ -n "$MODE" ] || usage_err "请指定 --record、--check 或 --selftest"

# ---- 纯逻辑：判断 DR 是否合格；返回 0 合格，否则把原因打到 stdout 并返回 1
# $1=DR 文本 $2=期望 SHA-1（可空=不核对证书）
dr_problems() {
  local dr="$1" sha="$2" low
  [ -n "$dr" ] || { say "读不到 DR（app 未签名？）"; return 1; }
  case "$dr" in
    *cdhash*) say "DR 含 cdhash：这是 ad-hoc 签名，每次构建都会变，TCC 授权会丢。请先 make-signing-cert.sh --apply，再用 build-dmg.sh 重新构建。"; return 1 ;;
  esac
  case "$dr" in
    *"identifier \"$BUNDLE_ID\""*) ;;
    *) say "DR 的 identifier 不是 ${BUNDLE_ID}（bundle id 永不更改）：$dr"; return 1 ;;
  esac
  if [ -n "$sha" ]; then
    low="$(printf '%s' "$sha" | tr 'A-F' 'a-f')"
    case "$dr" in
      *"H\"$low\""*) ;;
      *) say "DR 里没有固定证书 SHA-1 ${sha}：app 不是用固定证书签的。请 bash scripts/build-dmg.sh 重新构建。"; return 1 ;;
    esac
  fi
  return 0
}

# ---- 纯逻辑：基线与当前 DR 是否一致（规范化空白后逐字比较）
dr_same() { [ "$(normalize_dr "$1")" = "$(normalize_dr "$2")" ]; }

selftest() {
  local sha="ABCDEF0123456789ABCDEF0123456789ABCDEF01" good bad_adhoc bad_id n=0 f=0
  good="identifier \"$BUNDLE_ID\" and certificate leaf = H\"abcdef0123456789abcdef0123456789abcdef01\""
  bad_adhoc="cdhash H\"0123456789abcdef0123456789abcdef01234567\""
  bad_id="identifier \"app.ptt.interpreter\" and certificate leaf = H\"abcdef0123456789abcdef0123456789abcdef01\""
  t() { n=$((n+1)); if [ "$1" = "$2" ]; then say "  ok   $3"; else say "  FAIL $3"; f=$((f+1)); fi; }
  dr_problems "$good" "$sha" >/dev/null && r=0 || r=1; t "$r" 0 "合格 DR 通过"
  dr_problems "$bad_adhoc" "$sha" >/dev/null && r=0 || r=1; t "$r" 1 "ad-hoc(cdhash) 被拒"
  dr_problems "$bad_id" "$sha" >/dev/null && r=0 || r=1; t "$r" 1 "identifier 不符被拒"
  dr_problems "$good" "0000000000000000000000000000000000000000" >/dev/null && r=0 || r=1; t "$r" 1 "证书 SHA-1 不符被拒"
  dr_problems "" "$sha" >/dev/null && r=0 || r=1; t "$r" 1 "空 DR 被拒"
  dr_same "$good" "  identifier \"$BUNDLE_ID\"   and certificate leaf = H\"abcdef0123456789abcdef0123456789abcdef01\" " && r=0 || r=1; t "$r" 0 "空白差异视为相同"
  dr_same "$good" "${good}x" && r=0 || r=1; t "$r" 1 "内容不同视为不同"
  t "$(extract_dr "Executable=/x
designated => $good")" "$good" "extract_dr 取 designated 行"
  say "selftest：$n 项，失败 $f"
  [ "$f" = "0" ]
}

if [ "$MODE" = "selftest" ]; then selftest; exit $?; fi

require_macos
SHA_PINNED=""
if [ -f "$SHA1_FILE" ]; then SHA_PINNED="$(normalize_sha1 "$(head -n 1 "$SHA1_FILE")")"; fi
[ -n "$SHA_PINNED" ] || { warn "没有固定证书记录（${SHA1_FILE}）。DR 与证书的核对将跳过；先运行：bash scripts/make-signing-cert.sh --apply"; }

if [ "$DRY_RUN" = "1" ]; then
  say "[dry-run] codesign -d -r- \"$APP\"   # 读取 DR（只读）"
  if [ "$MODE" = "record" ]; then say "[dry-run] 将 DR 写入 $DR_BASELINE_FILE"; else say "[dry-run] 将当前 DR 与 $DR_BASELINE_FILE 比对"; fi
  exit 0
fi

[ -d "$APP" ] || die "找不到 ${APP}。下一步：bash scripts/build-dmg.sh --install（或手动拖入 /Applications），或用 --app 指定路径。"
raw="$(codesign -d -r- "$APP" 2>&1)" || die "codesign 读取失败：$raw"
DR="$(extract_dr "$raw")"
say "当前 DR：${DR:-<空>}"
problems="$(dr_problems "$DR" "$SHA_PINNED")" || { say "$problems"; die "DR 不合格，授权不会跨重装保留。"; }

if [ "$MODE" = "record" ]; then
  mkdir -p "$SIGN_STATE_DIR"
  if [ -f "$DR_BASELINE_FILE" ]; then cp "$DR_BASELINE_FILE" "$DR_BASELINE_FILE.bak" && say "已有基线，旧基线备份到 $DR_BASELINE_FILE.bak"; fi
  { printf '%s\n' "$DR"; } > "$DR_BASELINE_FILE"
  say "已记录基线到 ${DR_BASELINE_FILE}。下一步：重新构建并覆盖安装，再运行 --check（共两次，两次都通过才算验收）。"
  exit 0
fi

[ -f "$DR_BASELINE_FILE" ] || die "还没有基线。下一步：先在第一次安装后运行 bash scripts/verify-signing-dr.sh --record。"
BASE="$(head -n 1 "$DR_BASELINE_FILE")"
if dr_same "$BASE" "$DR"; then
  say "通过：DR 与基线一致，授权应可跨重装保留（仍需在真机确认系统设置里的权限开关没有被重置）。"
else
  say "不一致！"
  say "基线：$BASE"
  say "当前：$DR"
  die "DR 变了：授权会失效。检查是否换了证书（SHA-1）、改了 bundle id，或这次构建走了 ad-hoc 回落（build-dmg.sh --adhoc）。"
fi
