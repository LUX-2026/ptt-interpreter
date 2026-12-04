#!/usr/bin/env bash
# 生成/校验 Rust 第三方许可证清单（cargo-about），并可复跑 RustSec 安全公告（cargo-deny）。
# 用法：bash scripts/gen-licenses.sh [--check | --write | --advisories | --selftest] [--help]
#   --check（默认）：只读。用 cargo-about 生成到临时文件，与 THIRD_PARTY_LICENSES.generated.md
#                    逐字节比较，并核对 THIRD_PARTY_LICENSES.md 的计数与 cargo tree；任何漂移退出 1。
#   --write：重新生成 THIRD_PARTY_LICENSES.generated.md 并更新 THIRD_PARTY_LICENSES.md 的计数行（幂等）。
#   --advisories：运行 cargo deny check advisories；需联网拉 RustSec advisory-db，
#                 无网络时明确退出 2（“未检查”，不假装通过）。
#   --selftest：离线自检（临时 fixtures + 假 cargo），覆盖绿路径、清单漂移、计数漂移、无网络公告。
# 输入：Cargo.lock（--locked，不升级任何依赖）+ about.toml；目标固定为 macOS universal
#       （aarch64-apple-darwin + x86_64-apple-darwin，与 spec/packaging.md 一致）。
# 计数口径：name+version 去重，排除 workspace 成员；与 cargo tree 同目标、同 feature 集合的 union 一致。
# 退出码：0 通过；1 生成/校验失败；2 用法错误、缺工具或需要联网/用户操作。
# 环境变量（仅供 --selftest 内部使用）：LIC_ROOT 覆盖仓库根，避免自检触碰真实清单。
set -uo pipefail
. "$(dirname "$0")/lib/common.sh"

MODE=check
MODE_EXPLICIT=0
ADVISORIES=0
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --check) MODE=check; MODE_EXPLICIT=1 ;;
    --write) MODE=write; MODE_EXPLICIT=1 ;;
    --selftest) MODE=selftest ;;
    --advisories) ADVISORIES=1 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done

LIC_ROOT_ENV="${LIC_ROOT:-}"
LIC_ROOT="${LIC_ROOT:-$PTT_ROOT}"
GENERATED_REL="THIRD_PARTY_LICENSES.generated.md"
DOC_REL="THIRD_PARTY_LICENSES.md"
LIC_TARGETS="aarch64-apple-darwin x86_64-apple-darwin"
MARK_BEGIN='<!-- GEN-LICENSES:COUNT -->'
MARK_END='<!-- /GEN-LICENSES:COUNT -->'
LICENSE_CMD_TIMEOUT=300
ADVISORY_CMD_TIMEOUT=240

WORK_TMP=""
ABOUT_FINAL=""
TREE_FINAL=""
COUNT=""
prepare_work() { make_tmp_dir WORK_TMP; }

# 生成 cargo-about 的紧凑输出（name<TAB>version<TAB>license，每行一个包）。
# 模板内嵌，避免新增文件；--offline 保证不联网。
generate_about() { # 输出文件
  local out="$1" tmpl="$WORK_TMP/licenses.hbs"
  {
    printf '%s' '{{#each crates}}{{this.package.name}}	{{this.package.version}}	{{this.license}}'
    printf '\n'
    printf '%s\n' '{{/each}}'
  } > "$tmpl"
  if ! with_timeout "$LICENSE_CMD_TIMEOUT" cargo about generate -c "$LIC_ROOT/about.toml" \
      --target aarch64-apple-darwin --target x86_64-apple-darwin \
      --offline --locked -o "$out" "$tmpl"; then
    warn "cargo about 生成失败。检查 cargo-about 是否安装（cargo about --version）、依赖是否已 fetch（--offline）、about.toml 的 accepted 是否覆盖实际许可。"
    return 1
  fi
}

# workspace 成员名（每行一个），用于从清单里排除自有 crate。
workspace_members() { # 输出文件
  cargo tree --workspace --depth 0 --prefix none 2>/dev/null \
    | awk 'NF {print $1}' | sort -u > "$1" || return 1
  [ -s "$1" ] || { warn "无法读取 workspace 成员（cargo tree --depth 0 输出为空）"; return 1; }
}

# 读取 cargo-about 原始输出，排除 workspace 成员并按 name/version 排序。
about_list() { # 原始文件 成员文件 输出文件
  local raw="$1" mem="$2" out="$3"
  awk -F'\t' 'NF >= 3 {print $1 "\t" $2 "\t" $3}' "$raw" \
    | awk -F'\t' 'NR == FNR {skip[$1] = 1; next} !($1 in skip)' "$mem" - \
    | sort -t "$(printf '\t')" -k1,1 -k2,2 > "$out"
}

# 读取 cargo tree（固定目标 + normal/build/dev）的包集合，排除 workspace 成员。
tree_list() { # 成员文件 输出文件
  local mem="$1" out="$2" raw="$WORK_TMP/tree.raw" t
  : > "$raw"
  for t in $LIC_TARGETS; do
    if ! cargo tree --workspace --target "$t" -e normal,build,dev --prefix none 2>/dev/null \
        | awk 'NF >= 2 {v = $2; sub(/^v/, "", v); print $1 "\t" v}' >> "$raw"; then
      warn "cargo tree 失败（目标 ${t}）"
      return 1
    fi
  done
  [ -s "$raw" ] || { warn "cargo tree 输出为空"; return 1; }
  sort -u "$raw" | awk -F'\t' 'NR == FNR {skip[$1] = 1; next} !($1 in skip)' "$mem" - > "$out"
}

# 比较 cargo-about 与 cargo tree 的包集合；不一致时打印差异并返回 1。
compare_sets() { # about 文件 tree 文件
  local about="$1" tree="$2" only_a="$WORK_TMP/only-about" only_t="$WORK_TMP/only-tree"
  local set_a="$WORK_TMP/about.set" set_t="$WORK_TMP/tree.set" n_a n_t
  cut -f1,2 "$about" | sort -u > "$set_a"
  cut -f1,2 "$tree" | sort -u > "$set_t"
  comm -23 "$set_a" "$set_t" > "$only_a"
  comm -13 "$set_a" "$set_t" > "$only_t"
  n_a="$(wc -l < "$only_a" | tr -d ' ')"
  n_t="$(wc -l < "$only_t" | tr -d ' ')"
  if [ "$n_a" != "0" ] || [ "$n_t" != "0" ]; then
    warn "cargo-about 与 cargo tree 的包集合不一致（about 独有 ${n_a}，tree 独有 ${n_t}）"
    [ "$n_a" = "0" ] || { say "  about 独有："; head -n 20 "$only_a" | sed 's/^/    /'; }
    [ "$n_t" = "0" ] || { say "  tree 独有："; head -n 20 "$only_t" | sed 's/^/    /'; }
    return 1
  fi
  return 0
}

# 渲染 THIRD_PARTY_LICENSES.generated.md 的完整内容。
render_generated() { # 清单文件 计数 输出文件
  local list="$1" count="$2" out="$3"
  {
    printf '%s\n\n' '# 第三方许可证清单（自动生成，勿手改）'
    printf '%s\n' '> 生成入口：`bash scripts/gen-licenses.sh --write`。输入：`Cargo.lock`（--locked）+ `about.toml`。'
    printf '%s\n' '> 目标：`aarch64-apple-darwin`、`x86_64-apple-darwin`（macOS universal）；口径：name+version 去重，排除 workspace 成员。'
    printf '> 第三方包数量：%s（与 `cargo tree` 同目标、同 feature 集合的 union 一致）。\n\n' "$count"
    printf '%s\n' '| 包 | 版本 | SPDX 许可证 |' '|---|---|---|'
    awk -F'\t' '{printf "| %s | %s | %s |\n", $1, $2, $3}' "$list"
  } > "$out"
}

# 读取 THIRD_PARTY_LICENSES.md 计数标记里的数字。
doc_count() { # 文档文件
  local doc="$1" line n
  [ -f "$doc" ] || { warn "缺少 $DOC_REL"; return 1; }
  line="$(grep -o "$MARK_BEGIN.*$MARK_END" "$doc" 2>/dev/null | head -n 1)"
  [ -n "$line" ] || { warn "$DOC_REL 缺少计数标记 $MARK_BEGIN"; return 1; }
  n="$(printf '%s\n' "$line" | sed -E 's/.*数量：([0-9]+).*/\1/')"
  case "$n" in
    ''|*[!0-9]*) warn "无法解析 $DOC_REL 的计数：$line"; return 1 ;;
  esac
  printf '%s\n' "$n"
}

# 把计数写回 THIRD_PARTY_LICENSES.md 的标记行。
write_doc_count() { # 文档文件 计数
  local doc="$1" n="$2" tmp="$1.tmp.$$"
  [ -f "$doc" ] || { warn "缺少 $DOC_REL"; return 1; }
  grep -qF "$MARK_BEGIN" "$doc" || { warn "$DOC_REL 缺少计数标记 $MARK_BEGIN"; return 1; }
  awk -v b="$MARK_BEGIN" -v e="$MARK_END" -v n="$n" '
    index($0, b) { printf "%sRust 第三方包数量：%s（与 `cargo tree` 同目标、同 feature 集合的 union 一致）%s\n", b, n, e; next }
    { print }
  ' "$doc" > "$tmp" || { warn "无法写入 $tmp"; return 1; }
  mv "$tmp" "$doc" || { warn "无法替换 $doc"; return 1; }
}

# 生成两份集合（about / tree）并校验一致，结果放进全局变量。
run_collect() {
  local about_raw="$WORK_TMP/about.raw" about_final="$WORK_TMP/about.final"
  local members="$WORK_TMP/members" tree_final="$WORK_TMP/tree.final"
  workspace_members "$members" || return 1
  generate_about "$about_raw" || return 1
  [ -s "$about_raw" ] || { warn "cargo-about 输出为空（检查 Cargo.lock 与 about.toml）"; return 1; }
  about_list "$about_raw" "$members" "$about_final" || return 1
  [ -s "$about_final" ] || { warn "排除 workspace 成员后清单为空"; return 1; }
  tree_list "$members" "$tree_final" || return 1
  compare_sets "$about_final" "$tree_final" || return 1
  ABOUT_FINAL="$about_final"
  TREE_FINAL="$tree_final"
  COUNT="$(wc -l < "$about_final" | tr -d ' ')"
}

run_check() {
  run_collect || return 1
  local generated="$WORK_TMP/generated.md" dest="$LIC_ROOT/$GENERATED_REL" dc
  render_generated "$ABOUT_FINAL" "$COUNT" "$generated" || return 1
  if [ ! -f "$dest" ]; then
    warn "缺少生成清单 ${GENERATED_REL}。下一步：bash scripts/gen-licenses.sh --write"
    return 1
  fi
  if ! cmp -s "$generated" "$dest"; then
    warn "生成清单已过期。下一步：bash scripts/gen-licenses.sh --write"
    diff -u "$dest" "$generated" 2>/dev/null | head -n 40
    return 1
  fi
  dc="$(doc_count "$LIC_ROOT/$DOC_REL")" || return 1
  if [ "$dc" != "$COUNT" ]; then
    warn "$DOC_REL 计数 ${dc:-（缺失）} ≠ 生成计数 ${COUNT}。下一步：bash scripts/gen-licenses.sh --write"
    return 1
  fi
  say "许可证清单通过：第三方包 ${COUNT}（cargo-about 与 cargo tree 一致）"
  return 0
}

run_write() {
  run_collect || return 1
  local generated="$WORK_TMP/generated.md" dest tmp
  dest="$LIC_ROOT/$GENERATED_REL"; tmp="$dest.tmp.$$"
  render_generated "$ABOUT_FINAL" "$COUNT" "$generated" || return 1
  cp "$generated" "$tmp" && mv "$tmp" "$dest" || { warn "无法写入 $dest"; return 1; }
  write_doc_count "$LIC_ROOT/$DOC_REL" "$COUNT" || return 1
  say "已写入 ${GENERATED_REL}；第三方包 ${COUNT}（cargo-about 与 cargo tree 一致）"
  say "已同步 $DOC_REL 的计数行"
  return 0
}

run_advisories() {
  need_cmd cargo "先运行 bash scripts/bootstrap.sh（安装 Rust），或 source ~/.cargo/env"
  local out rc=0
  make_tmp_file out
  with_timeout "$ADVISORY_CMD_TIMEOUT" cargo deny check advisories > "$out" 2>&1 || rc=$?
  cat "$out"
  if grep -qiE 'failed to fetch advisory database|failed to clone|unable to access|operation timed out|recv failure|could not resolve host|network is unreachable' "$out"; then
    warn "未联网：RustSec advisory-db 拉取失败，advisories 未检查（不是通过）。"
    say "下一步：网络恢复后运行 bash scripts/gen-licenses.sh --advisories，并复核输出。"
    return 2
  fi
  if [ "$rc" -ne 0 ]; then
    warn "cargo deny check advisories 失败（退出码 ${rc}）"
    return 1
  fi
  say "advisories 通过"
  return 0
}

# ---------------------------------------------------------------- 自检
selftest() {
  local T bin root fx ok=0
  make_tmp_dir T
  bin="$T/bin"; root="$T/root"; fx="$T/fixtures"
  mkdir -p "$bin" "$root" "$fx"

  cat > "$bin/cargo" <<'FAKE'
#!/usr/bin/env bash
set -u
cmd="${1:-}"
case "$cmd" in
  about)
    [ "${FAKE_ABOUT_FAIL:-0}" = "1" ] && { echo "fake cargo about failed" >&2; exit 1; }
    out=""; prev=""
    for a in "$@"; do [ "$prev" = "-o" ] && out="$a"; prev="$a"; done
    [ -n "$out" ] || { echo "fake cargo about: missing -o" >&2; exit 2; }
    cp "$FAKE_DIR/about.tsv" "$out"
    ;;
  tree)
    depth0=0; prev=""
    for a in "$@"; do
      [ "$prev" = "--depth" ] && [ "$a" = "0" ] && depth0=1
      prev="$a"
    done
    if [ "$depth0" = "1" ]; then cat "$FAKE_DIR/members.txt"; else cat "$FAKE_DIR/tree.tsv"; fi
    ;;
  deny)
    case "${FAKE_DENY:-ok}" in
      offline)
        echo "failed to fetch advisory database https://github.com/RustSec/advisory-db: Operation timed out" >&2
        exit 1 ;;
      fail) echo "advisory found" >&2; exit 1 ;;
      *) echo "advisories ok"; exit 0 ;;
    esac
    ;;
  *) echo "fake cargo: unsupported $cmd" >&2; exit 2 ;;
esac
FAKE
  chmod +x "$bin/cargo"

  # fixtures：两个第三方包 + 一个 workspace 成员；tree 与 about 一致。
  printf 'ptt-core v1.0.0\n' > "$fx/members.txt"
  printf 'alpha\t1.0.0\tMIT\nbeta\t2.0.0\tApache-2.0\nptt-core\t1.0.0\tApache-2.0\n' > "$fx/about.tsv"
  printf 'alpha v1.0.0\nbeta v2.0.0\nptt-core v1.0.0\n' > "$fx/tree.tsv"
  printf '# 第三方许可\n\n%s旧值 999%s\n' "$MARK_BEGIN" "$MARK_END" > "$root/$DOC_REL"

  # shellcheck disable=SC2086
  lic() { env PATH="$bin:$PATH" LIC_ROOT="$root" FAKE_DIR="$fx" FAKE_DENY="${FAKE_DENY:-ok}" bash "$PTT_SELF" "$@"; }

  out="$(lic --write 2>&1)"; rc=$?
  [ "$rc" = 0 ] || { echo "  FAIL --write 退出码 ${rc}：$out"; ok=1; }
  [ -f "$root/$GENERATED_REL" ] || { echo "  FAIL --write 没有生成 $GENERATED_REL"; ok=1; }
  grep -q '第三方包数量：2' "$root/$GENERATED_REL" 2>/dev/null || { echo "  FAIL 生成清单计数不是 2"; ok=1; }
  grep -q "$MARK_BEGIN.*数量：2.*$MARK_END" "$root/$DOC_REL" 2>/dev/null || { echo "  FAIL 文档计数没有回写 2"; ok=1; }
  sum1="$(cksum "$root/$GENERATED_REL" 2>/dev/null)"

  out="$(lic --write 2>&1)"; rc=$?
  sum2="$(cksum "$root/$GENERATED_REL" 2>/dev/null)"
  [ "$rc" = 0 ] && [ "$sum1" = "$sum2" ] || { echo "  FAIL --write 不幂等（${sum1} vs ${sum2}）"; ok=1; }

  out="$(lic --check 2>&1)"; rc=$?
  [ "$rc" = 0 ] || { echo "  FAIL --check 绿路径退出码 ${rc}：$out"; ok=1; }
  case "$out" in *"第三方包 2"*) : ;; *) echo "  FAIL --check 绿路径没有打印计数 2：$out"; ok=1 ;; esac

  # 红：about 多一个包（与 tree 不一致）
  printf 'gamma\t3.0.0\tISC\n' >> "$fx/about.tsv"
  out="$(lic --check 2>&1)"; rc=$?
  [ "$rc" = 1 ] || { echo "  FAIL about/tree 漂移应退出 1，实际 $rc"; ok=1; }
  case "$out" in *"不一致"*) : ;; *) echo "  FAIL about/tree 漂移没有说明“不一致”"; ok=1 ;; esac
  # 恢复
  printf 'alpha\t1.0.0\tMIT\nbeta\t2.0.0\tApache-2.0\nptt-core\t1.0.0\tApache-2.0\n' > "$fx/about.tsv"

  # 红：committed 生成清单过期
  printf 'stale\n' >> "$root/$GENERATED_REL"
  out="$(lic --check 2>&1)"; rc=$?
  [ "$rc" = 1 ] || { echo "  FAIL 清单过期应退出 1，实际 $rc"; ok=1; }
  case "$out" in *"过期"*) : ;; *) echo "  FAIL 清单过期没有提示“过期”"; ok=1 ;; esac
  out="$(lic --write 2>&1)"; rc=$?
  [ "$rc" = 0 ] || { echo "  FAIL 恢复过期清单失败：$out"; ok=1; }

  # 红：文档计数漂移
  cp "$root/$DOC_REL" "$T/doc.bak"
  sed -e "s/数量：2/数量：7/" "$T/doc.bak" > "$root/$DOC_REL"
  out="$(lic --check 2>&1)"; rc=$?
  [ "$rc" = 1 ] || { echo "  FAIL 文档计数漂移应退出 1，实际 $rc"; ok=1; }
  case "$out" in *"计数"*) : ;; *) echo "  FAIL 文档计数漂移没有提示“计数”"; ok=1 ;; esac
  cp "$T/doc.bak" "$root/$DOC_REL"

  # 无网络公告：退出 2 且明确“未检查”
  out="$(FAKE_DENY=offline lic --advisories 2>&1)"; rc=$?
  [ "$rc" = 2 ] || { echo "  FAIL advisories 无网络应退出 2，实际 $rc"; ok=1; }
  case "$out" in *"未联网"*"未检查"*) : ;; *) echo "  FAIL advisories 无网络没有明确“未检查”：$out"; ok=1 ;; esac
  out="$(FAKE_DENY=ok lic --advisories 2>&1)"; rc=$?
  [ "$rc" = 0 ] || { echo "  FAIL advisories 绿路径退出码 ${rc}：$out"; ok=1; }

  if [ "$ok" = 0 ]; then say "selftest OK"; return 0; fi
  warn "selftest 失败"
  return 1
}

if [ "$MODE" = "selftest" ]; then selftest; exit $?; fi
[ -n "$LIC_ROOT_ENV" ] || enter_root
prepare_work
RC=0
# 只给 --advisories 时不跑清单校验（避免无谓的 cargo-about）；显式 --check/--write 才跑。
if [ "$ADVISORIES" = 0 ] || [ "$MODE_EXPLICIT" = 1 ]; then
  case "$MODE" in
    check) run_check || RC=$? ;;
    write) run_write || RC=$? ;;
  esac
fi
if [ "$ADVISORIES" = 1 ]; then
  run_advisories || RC=$?
fi
exit "$RC"
