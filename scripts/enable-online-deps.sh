#!/usr/bin/env bash
# 联网启用依赖：把 docs/pitfalls.md 里各“联网启用步骤”脚本化。默认只打印计划（--dry-run），--apply 才真做。
# 用法：bash scripts/enable-online-deps.sh [--dry-run | --apply] [--only <项>]... [--ver <crate>=<版本>]... [--list] [--help]
#   项：sherpa-onnx | genai | tauri-nspanel | playwright（默认全选这 4 项）；
#       rusqlite | rubato-rtrb（“需先确认”项：版本文档未定，默认不处理，--apply 必须显式 --only，且 rusqlite/rtrb 要 --ver 给版本）。
#   --list           列出各项与当前状态（已启用/未启用）；--ver 例：--ver rusqlite=0.33 --ver rtrb=0.4.1（版本以你核对后的为准，脚本不替你猜）。
# 行为（--apply）：每项先检测是否已启用（grep Cargo.toml / package.json），已启用则跳过；改 Cargo.toml 前先打印 diff 并备份到 mktemp；
#   改完 cargo fetch（默认 crates.io 官方源）→ cargo check --offline；
#   任一步失败，或发现 Cargo.lock 里原有包的版本被改（Tauri/Svelte/sherpa/nspanel/cpal 等锁定依赖不得升级）→ 自动用备份还原并报错。
#   playwright：pnpm add -D 后 playwright install chromium（默认官方下载源）；失败还原 package.json 与 pnpm-lock.yaml。
#   所有联网命令带超时与重试上限；pid 锁防并发；脚本不改 THIRD_PARTY_LICENSES.md，只提示你同步。
# 退出码：0 成功（含全部已启用/仅预览）；1 失败（已还原，见“下一步”）；2 用法错误或需要你先操作（缺命令、缺 --ver、缺 --only）。
set -uo pipefail
. "$(dirname "$0")/lib/common.sh" || exit 1

ALL_ITEMS="sherpa-onnx genai rusqlite rubato-rtrb tauri-nspanel playwright"
AUTO_ITEMS="sherpa-onnx genai tauri-nspanel playwright"
MODE="dry"; DO_LIST=0; ONLY=""; VERS=""
APPLY_SET=0; DRY_SET=0

in_words() { case " $2 " in *" $1 "*) return 0 ;; esac; return 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --dry-run) DRY_SET=1; MODE="dry" ;;
    --apply) APPLY_SET=1; MODE="apply" ;;
    --list) DO_LIST=1 ;;
    --only|--only=*)
      if [ "$1" = "--only" ]; then
        [ $# -ge 2 ] || usage_err "--only 需要一个项名"
        v="$2"; shift
      else v="${1#--only=}"; fi
      in_words "$v" "$ALL_ITEMS" || usage_err "未知项：${v}（可选：${ALL_ITEMS}）"
      in_words "$v" "$ONLY" || ONLY="$ONLY $v" ;;
    --ver|--ver=*)
      if [ "$1" = "--ver" ]; then
        [ $# -ge 2 ] || usage_err "--ver 需要 <crate>=<版本>"
        v="$2"; shift
      else v="${1#--ver=}"; fi
      case "$v" in
        rusqlite=*|rtrb=*|rubato=*) ;;
        *) usage_err "--ver 只接受 rusqlite=<版本> | rtrb=<版本> | rubato=<版本>（得到：${v}）" ;;
      esac
      echo "${v#*=}" | grep -Eq '^[=^~]?[0-9]+(\.[0-9]+){0,2}$' || usage_err "版本格式不合法：${v}（例：0.33 或 =1.2.3）"
      VERS="$VERS $v" ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
[ "$APPLY_SET" = 1 ] && [ "$DRY_SET" = 1 ] && usage_err "--apply 与 --dry-run 不能同时给"
enter_root

# ---------------------------------------------------------------- 项定义
item_kind() { case "$1" in rusqlite|rubato-rtrb) echo pending ;; *) echo auto ;; esac; }
item_file() {
  case "$1" in
    sherpa-onnx) echo crates/asr/Cargo.toml ;;
    genai) echo crates/translate/Cargo.toml ;;
    rusqlite) echo crates/store/Cargo.toml ;;
    rubato-rtrb) echo crates/platform-macos/Cargo.toml ;;
    tauri-nspanel) echo apps/desktop/src-tauri/Cargo.toml ;;
    playwright) echo apps/desktop/package.json ;;
  esac
}
item_pkg() {   # cargo check 用的包名
  case "$1" in
    sherpa-onnx) echo ptt-asr ;; genai) echo ptt-translate ;; rusqlite) echo ptt-store ;;
    rubato-rtrb) echo ptt-platform-macos ;; tauri-nspanel) echo ptt-app ;;
  esac
}
item_desc() {
  case "$1" in
    sherpa-onnx) echo "crates/asr：声明 sherpa-onnx =2.0.0 并让 feature sherpa 依赖它（crates/diar 需手工同样声明；预编译静态库离线用 SHERPA_ONNX_ARCHIVE_DIR）" ;;
    genai) echo "crates/translate：声明 genai =0.7.1 与 tokio(time)，feature genai 依赖二者" ;;
    rusqlite) echo "crates/store：声明 rusqlite(bundled) 并让 feature sqlite 依赖它（版本待核对）" ;;
    rubato-rtrb) echo "crates/platform-macos：声明 rubato =5.0.1（spec/audio-pipeline §11）与 rtrb =0.4.1（替代 ringbuf 的实时环形缓冲；两者现已在 Cargo.toml 中，本项显示已启用）" ;;
    tauri-nspanel) echo "apps/desktop/src-tauri：macOS 目标依赖加 tauri-nspanel =2.1.1（之后的 OverlayPanel 实现仍需人工）" ;;
    playwright) echo "apps/desktop：pnpm add -D @playwright/test，再 playwright install chromium" ;;
  esac
}
# 依赖是否已声明：行首 name = { 或 name = "（不会把 feature 占位行 genai = [] 误判成已启用）
has_dep() { grep -Eq "^$2[[:space:]]*=[[:space:]]*[{\"]" "$1" 2>/dev/null; }
item_enabled() {
  case "$1" in
    sherpa-onnx) has_dep crates/asr/Cargo.toml sherpa-onnx ;;
    genai) has_dep crates/translate/Cargo.toml genai ;;
    rusqlite) has_dep crates/store/Cargo.toml rusqlite ;;
    rubato-rtrb) has_dep crates/platform-macos/Cargo.toml rubato && has_dep crates/platform-macos/Cargo.toml rtrb ;;
    tauri-nspanel) has_dep apps/desktop/src-tauri/Cargo.toml tauri-nspanel ;;
    playwright) grep -q '"@playwright/test"' apps/desktop/package.json 2>/dev/null ;;
  esac
}
get_ver() { # get_ver crate -> 版本（--ver 给的；rubato 缺省 =5.0.1；其余为空）
  local w
  for w in $VERS; do case "$w" in "$1="*) echo "${w#*=}"; return 0 ;; esac; done
  [ "$1" = "rubato" ] && echo "=5.0.1"
  return 0
}

# ---------------------------------------------------------------- 文本编辑（只做明确、可审查的整行替换/插入）
# ed_insert_after 文件 锚点整行 新行：在第一处锚点行之后插入一行；锚点不存在返回 1
ed_insert_after() {
  local f="$1" anchor="$2" line="$3" t
  make_tmp_file t
  awk -v a="$anchor" -v l="$line" '{print} !d && $0==a {print l; d=1} END{exit d?0:1}' "$f" >"$t" || return 1
  cat "$t" >"$f"
}
# ed_replace 文件 旧整行 新整行
ed_replace() {
  local f="$1" old="$2" new="$3" t
  make_tmp_file t
  awk -v o="$old" -v n="$new" '!d && $0==o {print n; d=1; next} {print} END{exit d?0:1}' "$f" >"$t" || return 1
  cat "$t" >"$f"
}
# build_edit 项 工作文件：对工作副本做该项的全部改动；失败时打印原因并返回 1
build_edit() {
  local item="$1" w="$2" v
  case "$item" in
    sherpa-onnx)
      ed_insert_after "$w" '[dependencies]' 'sherpa-onnx = { version = "=2.0.0", default-features = false, optional = true }' \
        && ed_replace "$w" 'sherpa = []' 'sherpa = ["dep:sherpa-onnx", "sherpa-onnx/static"]' ;;
    genai)
      if grep -Eq '^tokio[[:space:]]*=' "$w"; then warn "crates/translate/Cargo.toml 已有 tokio 声明，无法确定怎样变成 optional；请手工处理"; return 1; fi
      ed_insert_after "$w" '[dependencies]' 'tokio = { workspace = true, features = ["time"], optional = true }' \
        && ed_insert_after "$w" '[dependencies]' 'genai = { version = "=0.7.1", optional = true }' \
        && ed_replace "$w" 'genai = []' 'genai = ["dep:genai", "dep:tokio"]' ;;
    rusqlite)
      v="$(get_ver rusqlite)"; [ -n "$v" ] || return 1
      ed_insert_after "$w" '[dependencies]' "rusqlite = { version = \"$v\", features = [\"bundled\"], optional = true }" \
        && ed_replace "$w" 'sqlite = []' 'sqlite = ["dep:rusqlite"]' ;;
    rubato-rtrb)
      local rb rg
      rb="$(get_ver rubato)"; rg="$(get_ver rtrb)"; [ -n "$rb" ] && [ -n "$rg" ] || return 1
      ed_insert_after "$w" '[dependencies]' "rtrb = \"$rg\"" && ed_insert_after "$w" '[dependencies]' "rubato = \"$rb\"" ;;
    tauri-nspanel)
      ed_insert_after "$w" 'tauri-plugin-macos-permissions = "2"' 'tauri-nspanel = "=2.1.1"' ;;
  esac
}

# ---------------------------------------------------------------- 工具
logged() {  # 输出先落临时文件；失败回显末尾 30 行（成功静默）
  local log rc=0
  make_tmp_file log
  "$@" >"$log" 2>&1 || rc=$?
  if [ "$rc" -ne 0 ]; then tail -n 30 "$log" >&2; fi
  return "$rc"
}
retry() {  # retry 次数 命令...（重试上限；每次之间停 2 秒）
  local tries="$1" n=1; shift
  while :; do
    "$@" && return 0
    [ "$n" -ge "$tries" ] && return 1
    n=$((n+1)); warn "重试 $n/$tries"; sleep 2
  done
}
# lock_pairs Cargo.lock：每个包输出一行“名 版本”
lock_pairs() { awk '/^name = "/{n=$3; gsub(/"/,"",n)} /^version = "/{v=$3; gsub(/"/,"",v); if(n!=""){print n" "v; n=""}}' "$1"; }
# lock_regressed 前 后：前里有而后里没有的“名 版本”（即已有包被改版本/被移除）
lock_regressed() {
  local a b
  make_tmp_file a; make_tmp_file b
  lock_pairs "$1" | sort -u >"$a"; lock_pairs "$2" | sort -u >"$b"
  comm -23 "$a" "$b"
}
# json_lines 文件：去掉行尾逗号并排序，用于比较 package.json 是否只增不改
json_lines() { sed 's/,[[:space:]]*$//' "$1" | sort -u; }

# 集成点：EOD_LIB_ONLY=1 时只加载函数（供自检/测试 source），不执行主流程
[ -z "${EOD_LIB_ONLY:-}" ] || return 0

# ---------------------------------------------------------------- --list
list_items() {
  local it st
  echo "项目清单（项 / 类别 / 当前状态 / 动作）："
  for it in $ALL_ITEMS; do
    if item_enabled "$it"; then st="已启用"; else st="未启用"; fi
    printf '  %-15s %-8s %-6s %s\n' "$it" "$(item_kind "$it" | sed 's/auto/默认/; s/pending/需先确认/')" "$st" "$(item_desc "$it")"
  done
  echo "已由协调者加好的 Tauri 插件（脚本不重复添加）："
  for it in tauri-plugin-single-instance tauri-plugin-autostart tauri-plugin-macos-permissions; do
    if has_dep apps/desktop/src-tauri/Cargo.toml "$it"; then echo "  $it  已启用"; else echo "  $it  未声明（异常）"; fi
  done
  echo "说明：“需先确认”项版本以文档为准、脚本不猜；--apply 时要显式 --only，rusqlite/rtrb 另需 --ver。"
  echo "      未列入：backon、rusqlite_migration（可选）与 cidre 评估（仅评估）；需要时先定方案，再扩展本脚本。"
}
if [ "$DO_LIST" = 1 ]; then list_items; exit 0; fi

# ---------------------------------------------------------------- 选择
SELECTED=""
if [ -n "$ONLY" ]; then SELECTED="$ONLY"; else SELECTED="$AUTO_ITEMS"; fi

# ---------------------------------------------------------------- 预览（--dry-run）
sync_hint() {
  echo "  需同步文档（脚本不自动改）：THIRD_PARTY_LICENSES.md；建议跑 cargo deny check（若已装）。"
}
need_ver_msg() {
  need_user "项 $1 的版本尚未确定。下一步：先按 C16 复核许可与维护状态并选定版本，再用 --ver 给出，例如 --only $1 $2"
}
check_item_inputs() { # 返回 0 可继续；返回 3 需要版本（dry-run 只提示，apply 退出 2）
  case "$1" in
    rusqlite) [ -n "$(get_ver rusqlite)" ] || return 3 ;;
    rubato-rtrb) [ -n "$(get_ver rtrb)" ] || return 3 ;;
  esac
  return 0
}
ver_example() { case "$1" in rusqlite) echo "--ver rusqlite=<版本>" ;; rubato-rtrb) echo "--ver rtrb=<版本>" ;; esac; }

preview_item() {
  local it="$1" f w rc
  f="$(item_file "$it")"
  echo
  echo "==> ${it}：$(item_desc "$it")"
  if item_enabled "$it"; then echo "  已启用，跳过"; return 0; fi
  [ -f "$f" ] || { warn "找不到 $f"; return 1; }
  echo "  将改文件：$f$([ "$it" = playwright ] && echo '、apps/desktop/pnpm-lock.yaml' || echo '、Cargo.lock')"
  if [ "$it" = playwright ]; then
    echo "  将执行：pnpm -C apps/desktop add -D @playwright/test        （默认 npm registry）"
    echo "  将执行：pnpm -C apps/desktop exec playwright install chromium （默认官方下载源，可用 PTT_PLAYWRIGHT_MIRROR 覆盖；会下载浏览器，约百兆级）"
    sync_hint; return 0
  fi
  rc=0; check_item_inputs "$it" || rc=$?
  if [ "$rc" = 3 ]; then
    echo "  版本待核对：未给 $(ver_example "$it")，无法生成 diff。--apply 时必须 --only $it 并给出版本。"
  else
    make_tmp_file w; cat "$f" >"$w"
    if build_edit "$it" "$w"; then
      echo "  Cargo.toml 改动预览（diff -u）："
      diff -u "$f" "$w" | sed 's/^/    /' || true
    else warn "  无法生成改动：$f 里找不到预期的锚点行（文件已被改过？）。下一步：手工处理"; return 1; fi
  fi
  echo "  将执行：cargo fetch                                   （默认 crates.io 官方源）"
  echo "  将执行：cargo check --offline -p $(item_pkg "$it")      （不带 feature；feature 编译需手工处理）"
  echo "  守护：Cargo.lock 里已有包的版本若被改，自动还原 Cargo.toml/Cargo.lock 并报错"
  sync_hint
  return 0
}

# ---------------------------------------------------------------- 真执行（--apply）
RUST_CHAN="$(sed -n 's/^channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' rust-toolchain.toml 2>/dev/null | head -n 1)"
OFFICIAL_CWD=""

# cargo_in_mode mirror|official 秒 子命令 参数...
# official：在临时目录里运行并用 --manifest-path，忽略仓库 .cargo/config.toml，直连官方 crates.io（用于绕过本机镜像配置的兜底）
cargo_in_mode() {
  local mode="$1" secs="$2" sub="$3"; shift 3
  if [ "$mode" = mirror ]; then
    with_timeout "$secs" cargo "$sub" "$@"
  else
    local tc=""
    if command -v rustup >/dev/null 2>&1 && [ -n "$RUST_CHAN" ]; then tc="+$RUST_CHAN"; fi
    ( cd "$OFFICIAL_CWD" && with_timeout "$secs" cargo ${tc:+"$tc"} "$sub" "$@" --manifest-path "$PTT_ROOT/Cargo.toml" )
  fi
}

restore_files() { # restore_files 备份目录 文件...（文件名取 basename 备份；同名冲突时用相对路径哈希目录，这里只有 2 个文件无冲突）
  local bk="$1" f; shift
  for f in "$@"; do cat "$bk/$(basename "$f")" >"$f" || warn "还原 $f 失败，请手动 git diff 并 git checkout -- $f"; done
}

apply_cargo_item() {
  local it="$1" f bk w mode=mirror rc=0 bad
  f="$(item_file "$it")"
  rc=0; check_item_inputs "$it" || rc=$?
  [ "$rc" = 3 ] && need_ver_msg "$it" "$(ver_example "$it")"
  need_cmd cargo "source ~/.cargo/env 或先跑 bash scripts/bootstrap.sh"
  make_tmp_dir bk; make_tmp_file w
  cat "$f" >"$w"
  build_edit "$it" "$w" || { warn "无法生成改动（锚点缺失），未修改任何文件。下一步：手工处理"; return 1; }
  echo "  改动（diff -u）："; diff -u "$f" "$w" | sed 's/^/    /' || true
  cat "$f" >"$bk/$(basename "$f")"; cat Cargo.lock >"$bk/Cargo.lock"
  cat "$w" >"$f"
  echo "  已备份到临时目录并写入 ${f}；开始 cargo fetch（官方源）"
  if ! retry 2 logged cargo_in_mode mirror 900 fetch; then
    echo "  官方源失败，切换到临时目录绕过本机 cargo 配置再试一次（不改仓库配置）"
    mode=official
    if ! retry 1 logged cargo_in_mode official 900 fetch; then
      restore_files "$bk" "$f" Cargo.lock
      warn "${it}：cargo fetch 失败，已还原。下一步：检查网络/代理后重跑 bash scripts/enable-online-deps.sh --apply --only $it"
      return 1
    fi
  fi
  bad="$(lock_regressed "$bk/Cargo.lock" Cargo.lock)"
  if [ -n "$bad" ]; then
    restore_files "$bk" "$f" Cargo.lock
    warn "${it}：Cargo.lock 里已有包的版本被改动，已还原（锁定依赖不得升级）。被改/移除的包："
    printf '%s\n' "$bad" | head -n 20 >&2
    warn "下一步：别用本脚本硬上；先看 git diff 与 ADR，必要时由用户决定是否允许升级"
    return 1
  fi
  echo "  Cargo.lock 无既有包版本变化；cargo check --offline -p $(item_pkg "$it")"
  if ! logged cargo_in_mode "$mode" 1500 check --offline -p "$(item_pkg "$it")"; then
    restore_files "$bk" "$f" Cargo.lock
    warn "${it}：cargo check 失败，已还原。下一步：单独跑 cargo check -p $(item_pkg "$it") 看完整报错，核对版本是否与代码适配"
    return 1
  fi
  echo "  ✓ $it 已启用（Cargo.toml 与 Cargo.lock 已更新）。feature 编译与适配代码需手工完成，见 docs/pitfalls.md。"
  sync_hint
  return 0
}

apply_playwright() {
  local bk bad d=apps/desktop mirror="${PTT_PLAYWRIGHT_MIRROR:-}"
  need_cmd pnpm "先跑 bash scripts/bootstrap.sh 装好 Node/pnpm"
  make_tmp_dir bk
  cat "$d/package.json" >"$bk/package.json"; cat "$d/pnpm-lock.yaml" >"$bk/pnpm-lock.yaml"
  echo "  pnpm add -D @playwright/test（默认 npm registry）"
  if ! retry 2 logged with_timeout 600 pnpm -C "$d" add -D @playwright/test; then
    restore_files "$bk" "$d/package.json" "$d/pnpm-lock.yaml"
    warn "playwright：pnpm add 失败，已还原。下一步：检查网络后重跑 --only playwright"; return 1
  fi
  bad="$(comm -23 <(json_lines "$bk/package.json") <(json_lines "$d/package.json"))"
  if [ -n "$bad" ]; then
    restore_files "$bk" "$d/package.json" "$d/pnpm-lock.yaml"
    warn "playwright：package.json 里原有条目被改动，已还原。被改的行："; printf '%s\n' "$bad" | head -n 10 >&2
    return 1
  fi
  if [ -n "$mirror" ]; then
    echo "  playwright install chromium（PLAYWRIGHT_DOWNLOAD_HOST=${mirror}；失败回落官方）"
    if ! retry 2 logged with_timeout 1200 env PLAYWRIGHT_DOWNLOAD_HOST="$mirror" pnpm -C "$d" exec playwright install chromium \
       && ! retry 1 logged with_timeout 1200 pnpm -C "$d" exec playwright install chromium; then
      restore_files "$bk" "$d/package.json" "$d/pnpm-lock.yaml"
      warn "playwright：浏览器下载失败，已还原 package.json 与 pnpm-lock.yaml（node_modules 里可能残留包，pnpm install --frozen-lockfile 可对齐）。下一步：检查网络后重跑"
      return 1
    fi
  else
    echo "  playwright install chromium（官方下载源；可用 PTT_PLAYWRIGHT_MIRROR 覆盖）"
    if ! retry 2 logged with_timeout 1200 pnpm -C "$d" exec playwright install chromium; then
      restore_files "$bk" "$d/package.json" "$d/pnpm-lock.yaml"
      warn "playwright：浏览器下载失败，已还原 package.json 与 pnpm-lock.yaml（node_modules 里可能残留包，pnpm install --frozen-lockfile 可对齐）。下一步：检查网络，或自设 PTT_PLAYWRIGHT_MIRROR 后重跑"
      return 1
    fi
  fi
  echo "  ✓ playwright 已启用；运行：pnpm -C apps/desktop exec playwright test"
  sync_hint
  return 0
}

# ---------------------------------------------------------------- 主流程
if [ "$MODE" = dry ]; then
  echo "【预览模式 --dry-run】只打印计划，不改任何文件、不联网。确认无误后加 --apply 真正执行。"
  FAILN=0
  for it in $SELECTED; do preview_item "$it" || FAILN=$((FAILN+1)); done
  if [ -z "$ONLY" ]; then echo; echo "未选中的“需先确认”项：rusqlite、rubato-rtrb（版本待核对；需显式 --only 与 --ver，见 --list）。"; fi
  [ "$FAILN" -eq 0 ] && exit 0
  exit 1
fi

# --apply 真执行：先做不改动的前置检查，再取锁
for it in $SELECTED; do
  if [ "$(item_kind "$it")" = pending ] && [ -z "$ONLY" ]; then continue; fi
  item_enabled "$it" && continue
  rc=0; check_item_inputs "$it" || rc=$?
  [ "$rc" = 3 ] && need_ver_msg "$it" "$(ver_example "$it")"
done
[ -f "$HOME/.cargo/env" ] && ! command -v cargo >/dev/null 2>&1 && . "$HOME/.cargo/env"
acquire_lock "$PTT_ROOT/.cache/locks/enable-online-deps.lock"
make_tmp_dir OFFICIAL_CWD

FAILED=""; DONE=""
for it in $SELECTED; do
  echo
  echo "==> ${it}：$(item_desc "$it")"
  if item_enabled "$it"; then echo "  已启用，跳过"; continue; fi
  if [ "$it" = playwright ]; then apply_playwright; else apply_cargo_item "$it"; fi
  if [ $? -eq 0 ]; then DONE="$DONE $it"; else FAILED="$FAILED $it"; fi
done
echo
echo "================ 汇总 ================"
echo "成功：${DONE:- 无（或全部已启用）}"
if [ -n "$FAILED" ]; then echo "失败（均已还原）：$FAILED"; exit 1; fi
echo "提醒：把启用的依赖同步进 THIRD_PARTY_LICENSES.md，并跑 cargo deny check；再 bash scripts/check.sh。"
exit 0
