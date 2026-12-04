#!/usr/bin/env bash
# 一次性授权 codesign 使用固定自签证书的私钥，之后出包不再反复弹“允许访问密钥/输入密码”。
# 用法: bash scripts/allow-codesign.sh [--dry-run] [--help]
#   原理：对登录钥匙串执行 `security set-key-partition-list -S apple-tool:,apple:,codesign:`，
#   让 apple 工具（codesign）无需逐次授权即可用私钥签名。只需做一次；证书/私钥重新导入后需再做一次。
#   登录密码只在终端提示一次（read -s，不回显），只传给 security，不写文件、不进日志、不经命令行参数以外的任何地方。
#   注意：security 的 -k 只能经命令行传入，进程列表短暂可见；这是 Apple 工具的限制，所以请在自己的机器上、无他人时运行。
#   --dry-run 只打印将执行的命令（不读密码、不改钥匙串）。
# 前置：已用 scripts/make-signing-cert.sh 创建证书（登录钥匙串里有“TongChuanXiang Local Sign”）。
# 退出码：0 成功/空跑；1 失败；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
. "$(dirname "$0")/lib/signing-common.sh"
enter_root

DRY=0
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --dry-run) DRY=1 ;;
    *) usage_err "未知参数：${a}" ;;
  esac
done

sha="$(cert_sha1_in_keychain 2>/dev/null || true)"
[ -n "$sha" ] || die "登录钥匙串里没有“${CERT_NAME}”。下一步：bash scripts/make-signing-cert.sh --apply"
say "目标钥匙串：${LOGIN_KEYCHAIN}；证书 SHA-1：${sha}"

if [ "$DRY" = 1 ]; then
  say "[dry-run] 将执行：security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k <登录密码> ${LOGIN_KEYCHAIN}"
  say "空跑结束（未读密码、未改钥匙串）。"
  exit 0
fi

[ -t 0 ] || die "需要在交互终端里运行（要输入一次登录密码）。下一步：在终端 App 里直接跑本脚本。"
printf '请输入本机登录密码（不回显）：' >&2
IFS= read -rs pw; printf '\n' >&2
[ -n "$pw" ] || die "密码为空，已取消。"
if security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$pw" "$LOGIN_KEYCHAIN" >/dev/null 2>&1; then
  unset pw
  say "授权完成：之后 codesign 使用该私钥不再弹窗。"
else
  unset pw
  die "授权失败（多半是密码不对，或钥匙串被锁）。下一步：确认登录密码后重跑；仍失败则在“钥匙串访问”里对该私钥选“访问控制→允许所有应用程序访问”。"
fi
