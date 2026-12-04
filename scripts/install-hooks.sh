#!/usr/bin/env bash
# 安装 git pre-commit 钩子（契约漂移提醒，仅警告）。幂等：重复运行结果相同。
# 用法：bash scripts/install-hooks.sh [--check] [--uninstall] [--help]
#   （无参数）安装：在本仓库的 hooks 目录（git rev-parse --git-path hooks，兼容 worktree）写一个很小的 pre-commit 转发脚本，指向 scripts/hooks/pre-commit。
#   --check      只检查是否已安装（已装退出 0，未装退出 1），不写任何文件。
#   --uninstall  删除由本脚本安装的转发脚本（不是本脚本装的钩子不动）。
# 方案：写 .git/hooks/pre-commit 转发脚本，而不是改 core.hooksPath——不碰任何 git 配置（含仓库本地与全局），也不会让 scripts/hooks 下的非 git 钩子被误当成 git 钩子。
# 已有“不是本脚本装的” pre-commit 时不覆盖：改名为 pre-commit.bak.<时间戳> 备份后再装。
# 跳过钩子：SKIP_CONTRACT_HOOK=1 git commit …    退出码：0 成功；1 --check 未安装；2 用法错误/不在 git 仓库。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
MODE=install
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --check) MODE=check ;;
    --uninstall) MODE=uninstall ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
need_cmd git "xcode-select --install"
HOOKS_DIR="$(git rev-parse --git-path hooks 2>/dev/null)" || need_user "当前目录不是 git 仓库"
[ -f scripts/hooks/pre-commit ] || need_user "缺少 scripts/hooks/pre-commit（git status 看是否被误删）"
TARGET="$HOOKS_DIR/pre-commit"
MARK="# ptt-contract-hook (installed by scripts/install-hooks.sh)"
is_ours() { [ -f "$TARGET" ] && grep -qF "$MARK" "$TARGET"; }
case "$MODE" in
  check)
    if is_ours; then say "已安装：$TARGET"; exit 0; fi
    say "未安装。下一步：bash scripts/install-hooks.sh"; exit 1 ;;
  uninstall)
    if is_ours; then rm -f "$TARGET"; say "已卸载：$TARGET"; else say "没有由本脚本安装的 pre-commit，无需操作"; fi
    exit 0 ;;
esac
mkdir -p "$HOOKS_DIR"
if [ -e "$TARGET" ] && ! is_ours; then
  bak="$TARGET.bak.$(date +%Y%m%d%H%M%S)"
  mv "$TARGET" "$bak"
  warn "已有别的 pre-commit，已备份为 $bak"
fi
tmp="$TARGET.tmp.$$"
cat > "$tmp" <<HOOK
#!/usr/bin/env bash
$MARK
# 转发到仓库内的 scripts/hooks/pre-commit（仅警告，永远不拦提交）。
root="\$(git rev-parse --show-toplevel)"
[ -x "\$root/scripts/hooks/pre-commit" ] && exec "\$root/scripts/hooks/pre-commit" "\$@"
exit 0
HOOK
chmod +x "$tmp"
mv "$tmp" "$TARGET"
say "已安装：$TARGET → scripts/hooks/pre-commit（仅警告；SKIP_CONTRACT_HOOK=1 可跳过）"
