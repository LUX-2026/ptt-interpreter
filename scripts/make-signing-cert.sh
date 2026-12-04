#!/usr/bin/env bash
# 用法: bash scripts/make-signing-cert.sh [--dry-run | --apply] [--backup-dir DIR] [--help]
#
# 一次性创建“固定自签代码签名证书”（T-0022；spec/packaging.md「固定自签证书」）：
#   证书名 TongChuanXiang Local Sign，有效期到 2036-12-31，扩展用途 codeSigning，
#   导入登录钥匙串、设为代码签名信任，并导出加密 .p12 备份（私钥丢失 = 所有 TCC 授权失效）。
#   证书 SHA-1 记到 .secrets/signing/cert-sha1.txt，供 build-dmg.sh 固定使用。
#
# 默认是 --dry-run：只打印将执行的命令，不改钥匙串、不写任何文件。真实执行必须显式 --apply。
# 幂等：登录钥匙串里已有同名证书则只补记 SHA-1 并退出 0，不会重复创建；同名多份则报错（避免签错）。
# 副作用（--apply）：写登录钥匙串（可能弹系统授权框）、修改该证书的用户级信任设置、在备份目录写 .p12。
# 失败时：按提示的“下一步”处理；证书丢了只能重新创建，所有已有授权需重新给一次。
# 安全：.p12 口令不进命令行也不在结尾明文打印：openssl 用环境变量传口令；导入钥匙串时私钥 key.pem 与证书 cert.pem
#   一并经 security import 导入 .p12（-P 随机口令、回显遮蔽；PEM 分开导入在真机报 Unknown format，已弃用），同一 .p12 亦作备份；口令只写入 0600 文件
#   .secrets/signing/p12-passphrase.txt，结尾只提示路径；默认备份目录 .secrets/signing/backup 与口令同在项目内，
#   不算“分开存放”：口令请存密码管理器后删掉该文件，备份 .p12 另拷到另一块盘/云盘；备份目录已存在时不改它的权限
#   （只有本脚本新建的目录才 chmod 700）；备份目录里已有同名 .p12 时先改名留底，绝不覆盖；
#   （分开导入的 security 参数组合未在真机验证过：若 import 报格式错误，向上看报错，重跑本脚本是幂等的）；
#   临时目录（含私钥）由 mktemp 创建，退出（含失败/Ctrl-C）时自动删除；脚本不使用 sudo。
# 退出码：0 成功/已存在/空跑；1 失败；2 用法错误。
# 兼容 macOS 自带 bash 3.2 与 /usr/bin/openssl（LibreSSL）。
set -euo pipefail
# shellcheck source=lib/signing-common.sh
. "$(dirname "$0")/lib/signing-common.sh"

DRY_RUN=1
BACKUP_DIR="${PTT_SIGN_BACKUP_DIR:-$SIGN_STATE_DIR/backup}"
OPENSSL=/usr/bin/openssl

while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --dry-run) DRY_RUN=1 ;;
    --apply) DRY_RUN=0 ;;
    --backup-dir) shift; [ $# -gt 0 ] || usage_err "--backup-dir 需要参数"; BACKUP_DIR="$1" ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
case "$BACKUP_DIR" in
  /*) ;;
  *) usage_err "--backup-dir 必须是绝对路径：$BACKUP_DIR" ;;
esac
case "$BACKUP_DIR" in
  *..*|/|"$HOME"|/Users|/tmp|/var|/private|/Applications|/Library|/System) usage_err "--backup-dir 路径不安全：$BACKUP_DIR" ;;
esac
BACKUP_FILE="$BACKUP_DIR/TongChuanXiang-Local-Sign.p12"
P12_PASS_FILE="$SIGN_STATE_DIR/p12-passphrase.txt"

require_macos
command -v security >/dev/null || die "找不到 security 命令。"
[ -x "$OPENSSL" ] || die "找不到 ${OPENSSL}（需要 macOS 自带 openssl）。"

[ "$DRY_RUN" = "1" ] && say "== 空跑（--dry-run）：只打印命令，不做任何改动。真实执行请加 --apply ==" || say "== 真实执行（--apply）=="

# 1) 幂等检查（只读）
rc=0
existing="$(cert_sha1_in_keychain)" || rc=$?
[ "$rc" = "2" ] && die "登录钥匙串里有多份名为“${CERT_NAME}”的证书，无法确定用哪份。请在“钥匙串访问”里保留最早创建的一份、删除其余后重试。"
if [ -n "$existing" ]; then
  say "已存在证书“${CERT_NAME}”（SHA-1 ${existing}），跳过创建。"
  if [ "$DRY_RUN" = "1" ]; then
    say "[dry-run] 将把 SHA-1 记到 $SHA1_FILE"
  else
    mkdir -p "$SIGN_STATE_DIR"
    printf '%s\n' "$existing" > "$SHA1_FILE"
    say "已记录 SHA-1 到 $SHA1_FILE"
  fi
  # 上次可能在“导入成功、设信任/备份失败”处中断：只读检查这两项并提示（不自动补做，避免弹窗与覆盖）
  if ! security find-identity -p codesigning -v "$LOGIN_KEYCHAIN" 2>/dev/null | grep -q "$existing"; then
    warn "证书在钥匙串里，但不在“有效的代码签名身份”中（多半未设为信任）。到“钥匙串访问”双击该证书 → 信任 → 代码签名设为“始终信任”。"
  fi
  [ -f "$BACKUP_FILE" ] || warn "没有找到 .p12 备份（${BACKUP_FILE}）。请在“钥匙串访问”里导出该证书（含私钥）并妥善保管；私钥丢了=所有授权失效。"
  say "下一步：bash scripts/build-dmg.sh（构建并签名）。"
  exit 0
fi

# 2) 有效期天数（到 CERT_END_DATE）
end_epoch="$(date -j -f '%Y-%m-%d' "$CERT_END_DATE" +%s 2>/dev/null || date -d "$CERT_END_DATE" +%s 2>/dev/null || true)"
[ -n "$end_epoch" ] || die "无法计算到 $CERT_END_DATE 的天数（date 命令不支持）。"
DAYS=$(( (end_epoch - $(date +%s)) / 86400 ))
[ "$DAYS" -gt 365 ] || die "有效期天数异常（${DAYS}）；检查系统时间。"

TMP="TMP_DIR"
CONF="$TMP/cert.conf"; KEY="$TMP/key.pem"; CRT="$TMP/cert.pem"; P12="$TMP/id.p12"
P12_PASS="RANDOM_PASSWORD"
if [ "$DRY_RUN" = "0" ]; then
  make_tmp_dir TMP   # 0700，含私钥；退出时自动删除（common.sh）
  CONF="$TMP/cert.conf"; KEY="$TMP/key.pem"; CRT="$TMP/cert.pem"; P12="$TMP/id.p12"
  P12_PASS="$("$OPENSSL" rand -hex 16)"
  [ -n "$P12_PASS" ] || die "生成随机口令失败（openssl rand）。"
  MASK_SECRET="$P12_PASS"
  export P12_PASS   # 供 openssl 的 -passout env:P12_PASS 使用，避免口令出现在回显里
  # 用配置文件而非 -addext：LibreSSL 与 OpenSSL 都支持
  cat > "$CONF" <<EOF
[req]
distinguished_name = dn
x509_extensions = v3
prompt = no
[dn]
CN = $CERT_NAME
[v3]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
EOF
else
  say "  [dry-run] 写临时 openssl 配置：CN=${CERT_NAME}；basicConstraints=CA:false；keyUsage=digitalSignature；extendedKeyUsage=codeSigning"
fi

say "-- 将创建：${CERT_NAME}，有效期 ${DAYS} 天（到 ${CERT_END_DATE}），RSA 2048"
run "$OPENSSL" req -x509 -newkey rsa:2048 -nodes -keyout "$KEY" -out "$CRT" -days "$DAYS" -config "$CONF"
run "$OPENSSL" pkcs12 -export -inkey "$KEY" -in "$CRT" -name "$CERT_NAME" -out "$P12" -passout env:P12_PASS
# 先做备份目录，再动钥匙串：备份失败时钥匙串还没被改，可直接重试；旧备份改名留底，绝不覆盖
if [ -d "$BACKUP_DIR" ]; then
  say "备份目录已存在，不改它的权限：$BACKUP_DIR"
else
  run mkdir -p "$BACKUP_DIR"
  run chmod 700 "$BACKUP_DIR"   # 仅对本脚本新建的目录
fi
if [ -e "$BACKUP_FILE" ]; then
  OLD_BACKUP="$BACKUP_FILE.old.$(date +%Y%m%d%H%M%S)"
  say "备份目录里已有 ${BACKUP_FILE}，改名留底为 ${OLD_BACKUP}（旧口令仍对旧文件有效）"
  run mv "$BACKUP_FILE" "$OLD_BACKUP"
fi
run cp "$P12" "$BACKUP_FILE"
run chmod 600 "$BACKUP_FILE"
# 整体导入 .p12（pkcs12，一次导入私钥+证书，钥匙串自动配成身份）。注意：本行不是“分开导入、口令不上命令行”——
# 口令经 -P 传参，故会短暂出现在 ps 中（P3-v2-15-1 订正）。
# -T /usr/bin/codesign：允许 codesign 使用该私钥；首次签名若仍弹钥匙串框，选“始终允许”
#（2026-10-30 真机：分开导入 PEM 私钥报 “Unknown format in import”，故改为导入 .p12；口令为本次随机口令，
#  经 run 回显时被 MASK_SECRET 遮蔽，仅在 security 进程存活的瞬间可见于 ps，且同口令的私钥本就以明文在 0700 临时目录）
run security import "$P12" -f pkcs12 -k "$LOGIN_KEYCHAIN" -P "$P12_PASS" -T /usr/bin/codesign
# 信任用于代码签名（用户域；会弹系统授权框）。失败/取消后重跑本脚本会走“已存在”分支并提示补信任
run security add-trusted-cert -r trustRoot -p codeSign -k "$LOGIN_KEYCHAIN" "$CRT"

if [ "$DRY_RUN" = "1" ]; then
  say "[dry-run] 然后：计算 SHA-1 → 写入 ${SHA1_FILE}；备份口令写入 ${P12_PASS_FILE}（0600，不打印）"
  say "空跑结束。确认无误后：bash scripts/make-signing-cert.sh --apply"
  exit 0
fi

SHA1="$("$OPENSSL" x509 -in "$CRT" -noout -fingerprint -sha1 | sed 's/.*=//' | tr -d ':')"
mkdir -p "$SIGN_STATE_DIR"
printf '%s\n' "$SHA1" > "$SHA1_FILE"
( umask 077; printf '%s\n' "$P12_PASS" > "$P12_PASS_FILE" )
chmod 600 "$P12_PASS_FILE"
say ""
say "完成。证书 SHA-1：${SHA1}（已记到 ${SHA1_FILE}）"
say "备份文件：$BACKUP_FILE"
say "备份口令已写入（0600）：${P12_PASS_FILE}（不在终端打印；请存进密码管理器后删除该文件；丢失口令=备份作废）"
say "提醒：口令与备份同在项目 .secrets/ 内；口令建议存密码管理器后删掉口令文件。另拷备份是可选的（2026-10-30 用户裁定：丢了重新生成证书即可，代价是授权重给一次）。"
say "下一步：1) bash scripts/build-dmg.sh；2) 装好后 bash scripts/verify-signing-dr.sh --record"
