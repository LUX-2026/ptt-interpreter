# shellcheck shell=bash
# 脚本通用小工具（只被 source，不单独执行；兼容 macOS 自带 bash 3.2：无 mapfile/关联数组/${v,,}/&>>）。
# 用法：脚本开头（在 cd 之前）  . "$(dirname "$0")/lib/common.sh"  然后 enter_root 进入仓库根。
# 提供：
#   PTT_SELF / PTT_ROOT      当前脚本与仓库根的绝对路径（不依赖调用时的 cwd）
#   say / warn / die         输出；die 退出码 1（失败）
#   usage_err                用法错误，退出码 2；need_user / need_cmd 缺依赖或需用户操作，退出码 2
#   usage                    打印脚本头部注释（--help 用，不靠硬编码行号）
#   with_timeout 秒 命令...   timeout → gtimeout → perl 回退（macOS 默认没有 timeout）；超时返回 124，命令不存在 127；
#                             perl 回退下超时会杀整个进程组（孙进程不成孤儿）
#   make_tmp_dir/make_tmp_file 变量名   mktemp 并登记，脚本退出（含 Ctrl-C/TERM）时自动清理
#   register_cleanup 绝对路径 [前缀]  登记退出时要删除的路径；safe_rm_rf 路径 [必须位于的前缀]  带护栏的 rm -rf
#                             （前缀必填，缺省只接受 $TMPDIR/ptt.*；解析符号链接后仍须在前缀内；前缀为 / 拒绝）
#   acquire_lock 路径         pid 锁（符号链接，防并发；残留锁自动识别，接管串行化）；退出时自动释放
#   extract_tar_atomic        解压到临时目录再改名，避免半截目录被当成“已解压”
#   atomic_replace_dir 新 旧位置   先把旧的改名挪开再放新的，失败回滚旧版（--install 用）
#   ensure_utf8_locale        把 LC_ALL/LANG 强制成可用的 UTF-8（en_US/C.UTF-8/任一 UTF-8），非 UTF-8 下 awk/sed 会截断中文；找不到则 warn 并保持原样
#   uv_pip_install 包...      默认官方 PyPI，可用 UV_INDEX_URL 指定镜像；is_apple_silicon / is_rosetta
# 退出码约定：0 成功；1 失败；2 用法错误或需要用户操作（缺依赖、未知参数、需要装 Xcode CLT 等）。

[ -z "${PTT_COMMON_LOADED:-}" ] || return 0
PTT_COMMON_LOADED=1

PTT_SELF="$(cd "$(dirname "$0")" 2>/dev/null && pwd)/$(basename "$0")"
PTT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

say() { printf '%s\n' "$*"; }
warn() { printf '警告：%s\n' "$*" >&2; }
die() { printf '失败：%s\n' "$*" >&2; exit 1; }
usage_err() { printf '用法错误：%s（见 --help）\n' "$*" >&2; exit 2; }
need_user() { printf '需要你操作：%s\n' "$*" >&2; exit 2; }

# --help：打印脚本文件头部连续的注释块（第 2 行起，到第一行非注释为止）
usage() { sed -n '2,/^[^#]/{/^#/p;}' "$PTT_SELF" | sed 's/^# \{0,1\}//'; }

enter_root() { cd "$PTT_ROOT" || die "无法进入仓库根目录 $PTT_ROOT"; }

need_cmd() { command -v "$1" >/dev/null 2>&1 || need_user "缺少命令 $1。下一步：${2:-安装 $1 后重试}"; }

# ---- 超时（macOS 默认没有 timeout；brew install coreutils 提供 gtimeout）
with_timeout() {
  local secs="$1" rc=0
  shift
  if command -v timeout >/dev/null 2>&1; then
    timeout "$secs" "$@"
  elif command -v gtimeout >/dev/null 2>&1; then
    gtimeout "$secs" "$@"
  elif command -v perl >/dev/null 2>&1; then
    # 子进程自成进程组；超时后 TERM→KILL 整个进程组（孙进程不成孤儿），退出 124；命令不存在/exec 失败退出 127
    perl -e '
      use POSIX ":sys_wait_h";
      my $secs = shift @ARGV;
      my $pid = fork();
      exit 127 unless defined $pid;
      if ($pid == 0) { setpgrp(0, 0); exec { $ARGV[0] } @ARGV; exit 127; }
      my $to = 0;
      $SIG{ALRM} = sub { $to = 1; kill "TERM", -$pid; select(undef, undef, undef, 0.5); kill "KILL", -$pid; };
      alarm $secs;
      my $r;
      while (($r = waitpid($pid, 0)) == -1 && $!{EINTR}) { }
      alarm 0;
      exit 124 if $to;
      exit 127 if $r == -1;
      exit($? & 127 ? 128 + ($? & 127) : $? >> 8);
    ' "$secs" "$@" || rc=$?
    return "$rc"
  else
    warn "没有 timeout/gtimeout/perl，无法限时，直接运行：$1"
    "$@"
  fi
}

# ---- 带护栏的删除：绝对路径、无 .. 与通配符、不是系统/家目录本身；必须位于某前缀之内（含符号链接解析后的物理路径）
# 不给前缀时只允许 ${TMPDIR:-/tmp}/ptt.* 形态（make_tmp_* 创建的）；前缀为 / 或空一律拒绝。
# 物理路径校验：先解析被删对象“父目录”的真实路径再比对前缀，所以前缀之内的符号链接指向外部时拒绝；
# 被删对象本身是符号链接时只删链接本身（rm -rf 不跟随），不会删到目标。
safe_rm_rf() {
  local p="$1" prefix="${2:-}" tmpd pparent pprefix
  case "$p" in /*) ;; *) warn "拒绝删除非绝对路径：$p"; return 1 ;; esac
  case "$p" in *..*|*'*'*|*'?'*) warn "拒绝删除含 .. 或通配符的路径：$p"; return 1 ;; esac
  p="${p%/}"
  case "$p" in
    ""|/|"${HOME:-/nonexistent}"|/Users|/Applications|/Library|/System|/tmp|/var|/usr|/etc|/private|/opt|/bin|/sbin)
      warn "拒绝删除受保护路径：${p:-/}"; return 1 ;;
  esac
  if [ -z "$prefix" ]; then
    tmpd="${TMPDIR:-/tmp}"; tmpd="${tmpd%/}"
    case "$p" in
      "$tmpd"/ptt.?*) prefix="$tmpd" ;;
      *) warn "拒绝删除：未给前缀时只允许 $tmpd/ptt.* 形态：$p"; return 1 ;;
    esac
  fi
  prefix="${prefix%/}"
  if [ -z "$prefix" ]; then warn "拒绝删除：前缀不能是 /"; return 1; fi
  case "$p" in "$prefix"/?*) ;; *) warn "拒绝删除：$p 不在 $prefix 之内"; return 1 ;; esac
  if [ -e "$p" ] || [ -L "$p" ]; then
    pparent="$(cd "$(dirname "$p")" 2>/dev/null && pwd -P)" || { warn "拒绝删除：无法解析 $p 的父目录"; return 1; }
    pprefix="$(cd "$prefix" 2>/dev/null && pwd -P)" || { warn "拒绝删除：无法解析前缀 $prefix"; return 1; }
    case "$pparent/$(basename "$p")" in
      "$pprefix"/?*) ;;
      *) warn "拒绝删除：$p 经符号链接解析后在 $pprefix 之外（${pparent}）"; return 1 ;;
    esac
    rm -rf -- "$p"
  fi
  return 0
}

# ---- 退出清理（EXIT/INT/TERM 都会执行）
# register_cleanup 绝对路径 [必须位于的前缀]：前缀与 safe_rm_rf 同义；不给则只接受 $TMPDIR/ptt.* 形态
PTT_CLEANUP_LIST=""
register_cleanup() { PTT_CLEANUP_LIST="${PTT_CLEANUP_LIST}$1"$'\t'"${2:-}"$'\n'; }
_ptt_exit() {
  local rc=$? p pre
  if [ -n "$PTT_CLEANUP_LIST" ]; then
    # 不用管道，保持在当前 shell 里执行
    while IFS=$'\t' read -r p pre; do
      [ -n "$p" ] || continue
      safe_rm_rf "$p" "$pre" || true
    done <<EOF
$PTT_CLEANUP_LIST
EOF
  fi
  exit "$rc"
}
trap '_ptt_exit' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# make_tmp_dir 变量名：不能写成 d="$(make_tmp_dir)"（子 shell 里登记会丢失），所以用变量名回填
make_tmp_dir() {
  # 局部变量名带前缀：调用方常传 t/d/f 作变量名，否则 printf -v 会写进本函数的同名局部变量（动态作用域）
  local _mt_d _mt_t="${TMPDIR:-/tmp}"
  _mt_t="${_mt_t%/}"
  _mt_d="$(mktemp -d "$_mt_t/ptt.XXXXXX")" || die "无法创建临时目录（检查磁盘空间与 TMPDIR）"
  chmod 700 "$_mt_d"
  register_cleanup "$_mt_d" "$_mt_t"
  printf -v "$1" '%s' "$_mt_d"
}
make_tmp_file() {
  local _mt_f _mt_t="${TMPDIR:-/tmp}"
  _mt_t="${_mt_t%/}"
  _mt_f="$(mktemp "$_mt_t/ptt.XXXXXX")" || die "无法创建临时文件（检查磁盘空间与 TMPDIR）"
  register_cleanup "$_mt_f" "$_mt_t"
  printf -v "$1" '%s' "$_mt_f"
}

# ---- pid 锁：锁本身是一个符号链接，链接目标文字就是持有者 pid（ln -s 原子且一创建就带 pid，没有“已建未写 pid”的空窗）
# 持有者已不存在（被 kill -9 等）则视为残留并接管；接管由 "<锁>.takeover" 目录串行化，并在删除前复核仍是同一个残留 pid，
# 所以两个实例同时接管残留锁时，后到者不会删掉先到者新建的锁。兼容旧版目录锁（内有 pid 文件）。
acquire_lock() {
  local d="$1" pid g now tries=0
  case "$d" in /*) ;; *) d="$PWD/$d" ;; esac
  mkdir -p "$(dirname "$d")" || die "无法创建锁目录的父目录：$(dirname "$d")"
  g="$d.takeover"
  while :; do
    # 旧版目录锁：ln 会把链接建在目录里面而“成功”，所以先排除；-n：目标是指向目录的链接时也当作已存在
    if { [ -L "$d" ] || [ ! -d "$d" ]; } && ln -sn "$$" "$d" 2>/dev/null; then break; fi
    pid="$(_ptt_lock_pid "$d")"
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
      die "另一个实例正在运行（pid ${pid}，锁 ${d}）。等它结束，或确认没有后删除该锁再试。"
    fi
    tries=$((tries+1))
    [ "$tries" -le 12 ] || die "无法获取锁 ${d}（反复竞争失败），稍后重试。"
    if [ -z "$pid" ] && [ ! -e "$d" ] && [ ! -L "$d" ]; then continue; fi   # 刚被释放：直接重试
    if mkdir "$g" 2>/dev/null; then
      now="$(_ptt_lock_pid "$d")"
      if [ "$now" = "$pid" ]; then
        warn "发现残留锁（持有者已退出），接管：$d"
        rm -rf -- "$d"
      fi
      rmdir "$g" 2>/dev/null || true
    else
      sleep 1
      if [ "$tries" -ge 5 ]; then rmdir "$g" 2>/dev/null || true; fi   # 接管者崩溃留下的守卫
    fi
  done
  register_cleanup "$d" "$(dirname "$d")"
}
_ptt_lock_pid() {
  if [ -L "$1" ]; then readlink "$1" 2>/dev/null || true
  elif [ -d "$1" ]; then cat "$1/pid" 2>/dev/null || true
  fi
}

# ---- 解压到临时目录再改名：中断不会留下“看起来已解压”的半截目录
# extract_tar_atomic 压缩包 目标父目录 期望的顶层目录名
extract_tar_atomic() {
  local tb="$1" parent="$2" name="$3" tmp
  parent="$(cd "$parent" && pwd)" || return 1
  tmp="$(mktemp -d "$parent/.extract.XXXXXX")" || return 1
  register_cleanup "$tmp" "$parent"
  if ! tar -xjf "$tb" -C "$tmp"; then
    warn "解压失败：${tb}（文件可能损坏，先 bash scripts/verify-models.sh，必要时删除后重新 fetch-models.sh）"
    safe_rm_rf "$tmp" "$parent" || true
    return 1
  fi
  if [ ! -d "$tmp/$name" ]; then
    warn "解压结果里没有目录 ${name}（压缩包结构与预期不符）：$tb"
    safe_rm_rf "$tmp" "$parent" || true
    return 1
  fi
  mv "$tmp/$name" "$parent/$name" || return 1
  safe_rm_rf "$tmp" "$parent" || true
}

# ---- 原子替换目录（装 .app 用）：先把旧的改名挪开，再把新的改名就位；就位失败则把旧的改名放回，不会出现“两边都没有”
# atomic_replace_dir 新目录 目标目录     成功返回 0；失败返回 1，且目标位置保持原样（旧版仍在）
# 旧版本临时改名为 <目标>.old.<pid>，成功后删除（删除失败只告警，不影响结果）。两个路径须在同一文件系统（才是原子改名）。
atomic_replace_dir() {
  local new="${1%/}" dest="${2%/}" old
  old="$dest.old.$$"
  [ -d "$new" ] || { warn "新目录不存在：$new"; return 1; }
  if [ -e "$dest" ] || [ -L "$dest" ]; then
    mv "$dest" "$old" || { warn "无法移开旧版本 ${dest}（权限？）；旧版本未被改动"; return 1; }
    if ! mv "$new" "$dest"; then
      warn "无法把新版本移动到 ${dest}，正在恢复旧版本"
      if mv "$old" "$dest"; then warn "已恢复旧版本：$dest"; else warn "恢复失败！旧版本现在在 ${old}，请手动改回 $dest"; fi
      return 1
    fi
    safe_rm_rf "$old" "$(dirname "$dest")" || warn "新版本已就位，但旧版本残留在 ${old}，可手动删除"
  else
    mv "$new" "$dest" || { warn "无法把新版本移动到 $dest"; return 1; }
  fi
  return 0
}

# ---- Python 包：默认官方 PyPI；可用 UV_INDEX_URL 指定本机镜像
uv_pip_install() {
  local idx="${UV_INDEX_URL:-https://pypi.org/simple}"
  if ( export UV_INDEX_URL="$idx" UV_HTTP_TIMEOUT=60; with_timeout 900 uv pip install -q "$@" ); then
    return 0
  fi
  warn "从 $idx 安装 $* 失败"
  return 1
}

# ---- 芯片
ensure_utf8_locale() {
  local cur="${LC_ALL:-${LANG:-}}"
  case "$cur" in *[Uu][Tt][Ff]-8*|*[Uu][Tt][Ff]8*) return 0 ;; esac
  local l avail; avail="$(locale -a 2>/dev/null || true)"
  for l in en_US.UTF-8 C.UTF-8 zh_CN.UTF-8; do
    case "$avail" in *"$l"*|*"${l%.UTF-8}.utf8"*) export LC_ALL="$l" LANG="$l"; return 0 ;; esac
  done
  l="$(printf '%s\n' "$avail" | grep -iE 'utf-?8' | head -n1 || true)"
  if [ -n "$l" ]; then export LC_ALL="$l" LANG="$l"; else warn "本机没有任何 UTF-8 locale：中文处理可能被截断"; fi
}
is_apple_silicon() { [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = "1" ]; }
# 机器真实架构（arm64 / x86_64）：Rosetta 终端里 uname -m 会骗人，所以先看 hw.optional.arm64
native_arch() { if is_apple_silicon; then echo arm64; else uname -m; fi; }
is_rosetta() { [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = "1" ]; }

# ---- pnpm 依赖检查（N-153 / N-1045）
# worktree 里 node_modules 是指向主仓库的软链，pnpm 的 verify-deps-before-run 会认为“需要重装”并尝试清空 modules 目录
# （无 TTY 报 ERR_PNPM_ABORTED_REMOVE_MODULES_DIR_NO_TTY；有 TTY 则可能真的清掉主仓库的 node_modules）。
# pnpm 11 只认 pnpm_config_ 前缀（npm_config_ 仍供 npm 使用），两个都导出；所有 source 本文件的脚本一律关闭它。
export npm_config_verify_deps_before_run=false
export pnpm_config_verify_deps_before_run=false
# worktree（apps/desktop/node_modules 是软链）里 pnpm 关闭依赖检查后仍可能因无 TTY 走交互/清理分支：
# 只在检测到软链且用户未显式设 CI 时设 CI=true（主仓与真实 CI 不受影响）；调用方可用 PTT_NO_CI=1 关闭。
if [ -z "${CI:-}" ] && [ -z "${PTT_NO_CI:-}" ] && [ -L "$PTT_ROOT/apps/desktop/node_modules" ]; then
  export CI=true
fi

# ---- 目录体积（N-156）：目录内普通文件字节总和，忽略隐藏元数据目录 <dir>/.cache（HF 下载缓存）；
# packaging-readiness、verify-models、build-dmg 估算共用同一判据（不用 du：它按块取整且会计入 .cache）。输出一个整数。
dir_bytes() {
  local d="$1"
  find "$d" -path "$d/.cache" -prune -o -type f -exec stat -f %z {} + 2>/dev/null | awk '{s+=$1} END{printf "%d", s+0}'
}
