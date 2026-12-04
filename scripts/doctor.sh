#!/usr/bin/env bash
# 本机自检（只读）：工具链、locale、签名证书与 .secrets、打包资源摘要、git 钩子、git 状态，逐项给 绿/黄/红 与“缺什么给什么命令”。
# 用法：bash scripts/doctor.sh [--skip-resources] [--help]
#   --skip-resources  跳过“打包资源”一项（它会调用 packaging-readiness.sh --no-fix --json，复算模型 sha256，较慢；测试用）
# 检查项：rustc/cargo/node/pnpm/jq/sqlite3/cargo-nextest（缺必需项=红，缺可选项=黄）；locale 是否 UTF-8（否则黄）；
#   签名：钥匙串里有无固定自签证书（只读 security find-identity）、.secrets/signing 的 cert-sha1/口令文件/备份 p12、旧位置 .cache/signing；
#   资源：packaging-readiness 的绿/黄/红计数（公开仓不含模型/证书，红项不阻断开发）；钩子：install-hooks.sh --check；git：工作区是否干净。
# 只读：不安装、不写文件、不改钥匙串、不联网（packaging-readiness 以 --no-fix 运行）。不读取任何密钥/口令/p12 内容，只看文件是否存在与权限。
# 退出码：0 无红（可有黄）；1 有红；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
SKIP_RES=0
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --skip-resources) SKIP_RES=1 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root

NR=0; NY=0; NG=0
# row 等级(G/Y/R) 项 详情 [下一步]
row() {
  local tag
  case "$1" in G) tag="绿"; NG=$((NG+1)) ;; Y) tag="黄"; NY=$((NY+1)) ;; *) tag="红"; NR=$((NR+1)) ;; esac
  if [ -n "${4:-}" ]; then printf '[%s] %s — %s\n      下一步：%s\n' "$tag" "$2" "$3" "$4"; else printf '[%s] %s — %s\n' "$tag" "$2" "$3"; fi
}
# 文件权限（八进制后三位），取不到返回空
perm_of() { stat -f '%Lp' "$1" 2>/dev/null || stat -c '%a' "$1" 2>/dev/null || true; }

say "== 1. 工具链"
check_tool() { # 命令 级别(缺失时) 安装提示
  if command -v "$1" >/dev/null 2>&1; then
    local v; v="$("$1" --version 2>/dev/null | head -n 1 || true)"
    row G "$1" "${v:-已安装}"
  else row "$2" "$1" "未安装" "$3"; fi
}
check_tool rustc R "bash scripts/bootstrap.sh（或 https://rustup.rs；版本见 rust-toolchain.toml）"
check_tool cargo R "同上（rustup 随附）"
check_tool node R "brew install node（或 fnm）"
check_tool pnpm R "corepack enable && corepack prepare pnpm --activate（或 brew install pnpm）"
check_tool jq R "brew install jq（check-contracts 与 packaging-readiness 依赖）"
check_tool sqlite3 R "macOS 自带；缺失请检查 PATH"
if command -v cargo-nextest >/dev/null 2>&1; then row G "cargo-nextest" "已安装"; else row Y "cargo-nextest" "未安装（会回退 cargo test，较慢）" "bash scripts/setup-dev-tools.sh"; fi

say "== 2. locale"
CM="$(locale charmap 2>/dev/null || echo unknown)"
if [ "$CM" = "UTF-8" ]; then row G "locale" "字符集 UTF-8"; else row Y "locale" "字符集是 ${CM}（脚本中文输出/路径可能乱码；脚本已要求在 UTF-8 与 C 两种 locale 下都能跑）" "export LC_ALL=en_US.UTF-8"; fi

say "== 3. 签名证书（只读）"
SD="${PTT_SIGN_STATE_DIR:-.secrets/signing}"
SHA=""
[ -f "$SD/cert-sha1.txt" ] && SHA="$(head -n 1 "$SD/cert-sha1.txt" | tr -d ' \r')" || true
if [ "$(uname -s)" != "Darwin" ]; then
  row Y "签名证书" "非 macOS，跳过钥匙串检查"
elif [ -z "$SHA" ]; then
  row Y "签名证书" "没有 $SD/cert-sha1.txt（还没建证书，或在旧位置/别的机器）" "全新创建：bash scripts/make-signing-cert.sh（先空跑）再 --apply；换电脑需重建证书并重新授予系统权限"
elif security find-identity -p codesigning 2>/dev/null | grep -qi -- "$SHA"; then
  row G "签名证书" "钥匙串里有 SHA-1 ${SHA} 的代码签名身份"
else
  row Y "签名证书" "记录了 SHA-1 ${SHA}，但钥匙串里找不到（换电脑/钥匙串被重置？）" "证书已丢失：运行 bash scripts/make-signing-cert.sh --apply 重建，并重新授予系统权限"
fi
if [ -d .secrets ]; then
  P="$(perm_of .secrets)"
  if [ -n "$P" ] && [ "$P" != "700" ]; then row Y ".secrets 权限" "目录权限 ${P}，应为 700" "chmod 700 .secrets .secrets/signing"; else row G ".secrets 目录" "存在${P:+（权限 ${P}）}"; fi
  [ ! -f "$SD/p12-passphrase.txt" ] || row Y "口令文件" "$SD/p12-passphrase.txt 仍在项目内（与备份同处不算分开保管）" "把口令存进密码管理器后删除该文件"
  ls "$SD"/backup/*.p12 >/dev/null 2>&1 && row G "备份 p12" "$SD/backup 下有 .p12（另拷一份为可选；丢了重新生成证书即可，代价是授权重给一次）" || row Y "备份 p12" "$SD/backup 下没有 .p12" "有证书但没备份：从钥匙串导出 .p12 放到另一块盘（私钥丢了=所有授权作废）"
else
  row Y ".secrets" "目录不存在（没建过证书则正常）"
fi
[ ! -f .cache/signing/cert-sha1.txt ] || row Y "旧位置" ".cache/signing 还有签名状态（已迁到 .secrets/signing）" "mkdir -p -m 700 .secrets/signing && mv .cache/signing/* .secrets/signing/"

say "== 4. 打包资源"
if [ "$SKIP_RES" = 1 ]; then
  row Y "打包资源" "已按 --skip-resources 跳过"
elif ! command -v jq >/dev/null 2>&1; then
  row Y "打包资源" "缺 jq，无法解析" "brew install jq"
else
  J="$(with_timeout 600 bash scripts/packaging-readiness.sh --no-fix --json </dev/null 2>/dev/null || true)"
  if [ -z "$J" ] || ! printf '%s' "$J" | jq -e '.summary' >/dev/null 2>&1; then
    row Y "打包资源" "packaging-readiness 没给出 JSON" "bash scripts/packaging-readiness.sh --no-fix 看原因"
  else
    r="$(printf '%s' "$J" | jq -r '.summary.red')"; y="$(printf '%s' "$J" | jq -r '.summary.yellow')"; g="$(printf '%s' "$J" | jq -r '.summary.green')"; o="$(printf '%s' "$J" | jq -r '.summary.optional // 0')"
    if [ "$r" != "0" ]; then row Y "打包资源" "红 ${r}（公开仓不含模型/证书，不阻断开发；出包前再处理）/ 黄 ${y} / 绿 ${g}" "bash scripts/packaging-readiness.sh（默认会补齐能补的；其余按“下一步”）"
    elif [ "$y" != "0" ] && [ "$o" = "$y" ]; then row Y "打包资源" "无红；黄 ${y}（均可选模型未装，不阻断出包）/ 绿 ${g}" "bash scripts/packaging-readiness.sh 看逐条（可选模型由应用内按需下载）"
    elif [ "$y" != "0" ]; then row Y "打包资源" "无红；黄 ${y}（需用户操作/评审）/ 绿 ${g}" "bash scripts/packaging-readiness.sh 看黄项逐条"
    else row G "打包资源" "全绿（${g} 项）"; fi
  fi
fi

say "== 5. git 钩子与状态"
if bash scripts/install-hooks.sh --check >/dev/null 2>&1; then row G "pre-commit 钩子" "已安装"; else row Y "pre-commit 钩子" "未安装（契约漂移提醒，仅警告）" "bash scripts/install-hooks.sh"; fi
if command -v git >/dev/null 2>&1 && git rev-parse --git-dir >/dev/null 2>&1; then
  DIRTY="$(git status --porcelain 2>/dev/null | wc -l | tr -d ' ')"
  if [ "$DIRTY" = "0" ]; then row G "git 工作区" "干净"; else row Y "git 工作区" "${DIRTY} 个未提交改动" "git status 看清后提交（不 push）"; fi
else
  row Y "git" "不在 git 仓库内"
fi

echo
say "doctor：红 ${NR} / 黄 ${NY} / 绿 ${NG}"
if [ "$NR" -gt 0 ]; then say "有红项：按上面“下一步”处理后重跑 bash scripts/doctor.sh"; exit 1; fi
say "无红项（黄项不阻塞开发，打包前请逐条处理）"
