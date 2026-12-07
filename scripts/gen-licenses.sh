#!/usr/bin/env bash
# 生成/校验 Rust 第三方许可证清单（cargo-about），并可复跑 RustSec 安全公告（cargo-deny）。
# 用法：bash scripts/gen-licenses.sh [--check | --write | --advisories | --notices | --check-docs | --selftest] [--output <html>] [--help]
#   --check（默认）：只读。用 cargo-about 生成到临时文件，与 THIRD_PARTY_LICENSES.generated.json
#                    逐字节比较，并核对 THIRD_PARTY_LICENSES.md 的计数、清单署名与该文档一致；任何漂移退出 1。
#   --write：重新生成 THIRD_PARTY_LICENSES.generated.json 并更新 THIRD_PARTY_LICENSES.md 的计数行（幂等）。
#   JSON 清单形状：{"schema":"third-party-licenses/1","package_count":N,
#                  "packages":[{"name","version","license"}]}，排序固定，可逐字节复现。
#   --check-docs：只读、无需 cargo-about。核对清单每个模型的 license.id / license.notice 都在
#                 THIRD_PARTY_LICENSES.md 里（验收 16）；不一致退出 1。CI 静态作业跑这一档。
#   --notices：生成随包 HTML（默认 dist/licenses/third-party-notices.html，可用 --output 指定）。
#              输入：清单、Cargo.lock、生产依赖 LICENSE 文件、前端 node_modules、assets/licenses/；不联网、不手写正文。
#              推荐成员、可下载候选与 driver 的归属行齐全；非 driver 的 LicenseRef-* 必须有正文文件。
#   --advisories：运行 cargo deny check advisories；需联网拉 RustSec advisory-db，
#                 无网络时明确退出 2（“未检查”，不假装通过）。
#   --selftest：离线自检（临时 fixtures + 假 cargo），覆盖绿路径、清单漂移、计数漂移、无网络公告、
#               notices 覆盖与清单/文档一致性。
# 输入：Cargo.lock（--locked，不升级任何依赖）+ about.toml；目标固定为 macOS universal
#       （aarch64-apple-darwin + x86_64-apple-darwin，与 spec/packaging.md 一致）。
# 计数口径：name+version 去重，排除 workspace 成员；生产依赖（normal+build），与 cargo tree 同目标一致。
# 退出码：0 通过；1 生成/校验失败；2 用法错误、缺工具或需要联网/用户操作。
# 环境变量（仅供 --selftest / 构建覆盖使用）：LIC_ROOT 覆盖仓库根；LIC_MANIFEST 覆盖清单路径；
#       LIC_ASSETS 覆盖 assets/licenses；LIC_DOC 覆盖人读文档路径；NOTICES_OUTPUT 同 --output（--output 优先）；
#       LIC_FRONTEND_JSON 覆盖前端许可清单（自检用，跳过 pnpm）。
set -uo pipefail
# 排序必须与生成机器无关：默认 collation 会把 Inflector 排到小写包之后，换台机器生成的清单就与仓库里的
# 字节不一致，--check 随机变红。固定 C locale，清单才真的可逐字节复现。
export LC_ALL=C
# common.sh 的路径在运行时才确定，shellcheck 不跟随这种动态 source。
# shellcheck disable=SC1091
. "$(dirname "$0")/lib/common.sh"

MODE=check
MODE_EXPLICIT=0
ADVISORIES=0
NOTICES=0
CHECK_DOCS=0
OUTPUT="${NOTICES_OUTPUT:-}"
OUTPUT_GIVEN=0
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --check) MODE=check; MODE_EXPLICIT=1 ;;
    --write) MODE="write"; MODE_EXPLICIT=1 ;;
    --check-docs) CHECK_DOCS=1 ;;
    --notices) NOTICES=1 ;;
    --output)
      [ $# -ge 2 ] || usage_err "--output 需要路径"
      OUTPUT="$2"; OUTPUT_GIVEN=1; shift ;;
    --selftest) MODE=selftest ;;
    --advisories) ADVISORIES=1 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
[ "$OUTPUT_GIVEN" = 0 ] || [ "$NOTICES" = 1 ] || usage_err "--output 只能与 --notices 同用"

LIC_ROOT_ENV="${LIC_ROOT:-}"
LIC_ROOT="${LIC_ROOT:-$PTT_ROOT}"
GENERATED_REL="THIRD_PARTY_LICENSES.generated.json"
DOC_REL="THIRD_PARTY_LICENSES.md"
MANIFEST="${LIC_MANIFEST:-$LIC_ROOT/spec/models-manifest.json}"
ASSETS="${LIC_ASSETS:-$LIC_ROOT/assets/licenses}"
DOC="${LIC_DOC:-$LIC_ROOT/$DOC_REL}"
LIC_TARGETS="aarch64-apple-darwin x86_64-apple-darwin"
MARK_BEGIN='<!-- GEN-LICENSES:COUNT -->'
MARK_END='<!-- /GEN-LICENSES:COUNT -->'
LICENSE_CMD_TIMEOUT=300
ADVISORY_CMD_TIMEOUT=240

WORK_TMP=""
ABOUT_FINAL=""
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

# 读取 cargo tree（固定目标 + normal/build；dev 不随二进制分发，口径与 about.toml 一致）的包集合，排除 workspace 成员。
tree_list() { # 成员文件 输出文件
  local mem="$1" out="$2" raw="$WORK_TMP/tree.raw" t
  : > "$raw"
  for t in $LIC_TARGETS; do
    if ! cargo tree --workspace --target "$t" -e normal,build --prefix none 2>/dev/null \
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

# 渲染 THIRD_PARTY_LICENSES.generated.json 的完整内容（排序固定，逐字节可复现）。
render_generated() { # 清单文件 计数 输出文件
  local list="$1" count="$2" out="$3" pkgs="$WORK_TMP/packages.json"
  need_cmd jq "brew install jq"
  jq -Rn '[inputs | split("\t") | {name: .[0], version: .[1], license: .[2]}]' \
    < "$list" > "$pkgs" || { warn "无法把依赖清单转成 JSON"; return 1; }
  jq -n --slurpfile packages "$pkgs" --argjson count "$count" '{
      schema: "third-party-licenses/1",
      generated_by: "bash scripts/gen-licenses.sh --write",
      inputs: ["Cargo.lock", "about.toml"],
      targets: ["aarch64-apple-darwin", "x86_64-apple-darwin"],
      scope: "production dependencies (normal+build); unique by name+version; workspace members excluded",
      package_count: $count,
      packages: $packages[0]
    }' > "$out" || { warn "无法写入 JSON 清单 $out"; return 1; }
  [ -s "$out" ] || { warn "生成的 JSON 清单为空"; return 1; }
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
    index($0, b) { printf "%sRust 第三方包数量：%s（生产依赖 normal+build；与 `cargo tree` 同目标的 union 一致）%s\n", b, n, e; next }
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
  COUNT="$(wc -l < "$about_final" | tr -d ' ')"
}

run_check() {
  run_collect || return 1
  local generated="$WORK_TMP/generated.json" dest="$LIC_ROOT/$GENERATED_REL" dc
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
  dc="$(doc_count "$DOC")" || return 1
  if [ "$dc" != "$COUNT" ]; then
    warn "$DOC_REL 计数 ${dc:-（缺失）} ≠ 生成计数 ${COUNT}。下一步：bash scripts/gen-licenses.sh --write"
    return 1
  fi
  run_check_docs || return 1
  say "许可证清单通过：第三方包 ${COUNT}（cargo-about 与 cargo tree 一致）"
  return 0
}

run_write() {
  run_collect || return 1
  local generated="$WORK_TMP/generated.json" dest tmp
  dest="$LIC_ROOT/$GENERATED_REL"; tmp="$dest.tmp.$$"
  render_generated "$ABOUT_FINAL" "$COUNT" "$generated" || return 1
  # 这里的 A && B || C 是刻意的两步兜底：cp 或 mv 任一失败都报错退出。
  # shellcheck disable=SC2015
  cp "$generated" "$tmp" && mv "$tmp" "$dest" || { warn "无法写入 $dest"; return 1; }
  write_doc_count "$DOC" "$COUNT" || return 1
  say "已写入 ${GENERATED_REL}；第三方包 ${COUNT}（cargo-about 与 cargo tree 一致）"
  say "已同步 $DOC_REL 的计数行"
  return 0
}

# ---------------------------------------------------------------- 清单 ↔ 人读文档（验收 16）
# 清单每个模型的 license.notice 与 license.id 必须逐字出现在 THIRD_PARTY_LICENSES.md；
# 任何一边改了另一边没改就失败。只读、不联网、不需要 cargo-about。
run_check_docs() {
  need_cmd jq "brew install jq"
  [ -f "$MANIFEST" ] || { warn "缺少模型清单 $MANIFEST"; return 1; }
  [ -f "$DOC" ] || { warn "缺少人读许可文档 $DOC"; return 1; }
  jq -e '.schema_version == 2 and (.models | type == "array")' "$MANIFEST" >/dev/null 2>&1 \
    || { warn "$MANIFEST 不是 schema 2 清单（本检查依赖结构化 license）"; return 1; }
  local expected="$WORK_TMP/models.expected" actual="$WORK_TMP/models.actual" missing=0 n=0
  # 期望集合：id + license.id + notice（空 notice 直接失败）。
  if ! jq -r '.models[] | [.id, (.license.id // ""), (.license.notice // "")] | @tsv' "$MANIFEST" 2>/dev/null \
      | LC_ALL=C sort > "$expected"; then
    warn "无法读取清单模型许可字段"
    return 1
  fi
  n="$(wc -l < "$expected" | tr -d ' ')"
  [ "$n" -gt 0 ] || { warn "$MANIFEST 里没有模型"; return 1; }
  if [ -n "$(awk -F'\t' '$3 == "" || $3 ~ /^[[:space:]]*$/' "$expected")" ]; then
    warn "清单存在 license.notice 为空的模型"
    missing=1
  fi
  # 实际集合：只取第 2 节表格中「清单 id」列是反引号 id 的行，逐行配对 license.id 与 notice。
  # 这样既能发现缺行，也能发现 id 与许可/署名错配、重复行或陈旧行。
  sed -n '/^## 2\./,/^## 3\./p' "$DOC" | awk -F'|' '
    /^\|/ {
      id=$3; lid=$4; notice=$5;
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", id);
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", lid);
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", notice);
      if (id ~ /^`[^`]+`$/) { gsub(/`/, "", id); print id "\t" lid "\t" notice }
    }' | LC_ALL=C sort > "$actual"
  if ! cmp -s "$expected" "$actual"; then
    warn "清单与 ${DOC_REL} 第 2 节表格不一致（逐行比较 id / license.id / notice）"
    diff -u "$expected" "$actual" 2>/dev/null | head -n 40
    missing=1
  fi
  if [ "$missing" = 0 ]; then
    say "清单与 ${DOC_REL} 一致：${n} 个模型的 license.id / license.notice 逐行匹配"
  fi
  [ "$missing" = 0 ]
}

# ---------------------------------------------------------------- 随包 notices（验收 14）
html_escape() { jq -Rn -r --arg s "$1" '$s | @html'; }
escape_file() { jq -Rs -r '@html' < "$1"; }
html_anchor() { printf '%s' "$1" | tr -c 'A-Za-z0-9._-' '-'; }

# 模型 id + license.id → 随包正文文件（assets/licenses/ 下）。未知组合失败，逼新增模型时补正文。
model_license_files() { # 模型 id、license.id
  local id="$1" lid="$2"
  case "$lid" in
    Apache-2.0)
      printf '%s\n' "Apache-2.0.txt"
      if [ "$id" = "tts_vctk" ]; then printf '%s\n' "VCTK-CC-BY-4.0.txt"; fi
      ;;
    MIT)
      case "$id" in
        vad) printf '%s\n' "Silero-MIT.txt" ;;
        tts_melo) printf '%s\n' "MeloTTS-MIT.txt" ;;
        *) return 1 ;;
      esac
      ;;
    LicenseRef-FunASR-Model-License-1.1) printf '%s\n' "FunASR-Model-License-1.1.txt" ;;
    LicenseRef-*) printf '%s\n' "${lid}.txt" ;;
    *) return 1 ;;
  esac
}

# 用 cargo-about 的模板输出 Rust 生产依赖清单与全部许可正文（正文来自依赖自带的 LICENSE 文件）。
generate_rust_notices() { # 输出文件
  local out="$1" tmpl="$WORK_TMP/notices-rust.hbs"
  cat > "$tmpl" <<'HBS'
<h2 id="rust-dependencies">Rust 生产依赖</h2>
<p>下列 Rust 依赖随应用二进制分发，版本由 <code>Cargo.lock</code> 锁定；许可正文来自各依赖自带的 LICENSE 文件。</p>
<table class="deps">
<thead><tr><th>包</th><th>版本</th><th>许可证</th></tr></thead>
<tbody>
{{#each crates}}
<tr><td>{{package.name}}</td><td>{{package.version}}</td><td>{{license}}</td></tr>
{{/each}}
</tbody>
</table>
<h2 id="rust-license-texts">Rust 依赖许可正文</h2>
{{#each licenses}}
<section class="license">
<h3>{{name}} <code>{{id}}</code></h3>
<p class="used-by">使用包：{{#each used_by}}{{crate.name}} {{crate.version}}{{#unless @last}}、{{/unless}}{{/each}}</p>
<pre class="license-text">{{text}}</pre>
</section>
{{/each}}
HBS
  if ! with_timeout "$LICENSE_CMD_TIMEOUT" cargo about generate -c "$LIC_ROOT/about.toml" \
      --target aarch64-apple-darwin --target x86_64-apple-darwin \
      --offline --locked -o "$out" "$tmpl"; then
    warn "cargo about 生成 notices 失败。检查 cargo-about（cargo about --version）、依赖是否已 fetch（--offline）、about.toml 的 accepted/private 配置。"
    return 1
  fi
  [ -s "$out" ] || { warn "cargo about 生成的 Rust 许可正文为空"; return 1; }
}

# 前端生产依赖清单与正文：pnpm 给出包与 LICENSE 路径，正文按内容去重后逐份附上。
# 少数包未随附 LICENSE 文件时如实列出，不冒充正文；其余包必须能读到正文。
generate_frontend_notices() { # 输出文件
  local out="$1" json="$WORK_TMP/frontend.json" tdir="$WORK_TMP/frontend-texts"
  local lid name versions path c licfile licfiles h no_text=""
  mkdir -p "$tdir" || { warn "无法创建前端正文临时目录 $tdir"; return 1; }
  : > "$tdir/order"
  if [ -n "${LIC_FRONTEND_JSON:-}" ]; then
    cp "$LIC_FRONTEND_JSON" "$json" || { warn "无法读取 LIC_FRONTEND_JSON=$LIC_FRONTEND_JSON"; return 1; }
  else
    need_cmd pnpm "安装 pnpm（corepack enable）后运行 pnpm -C apps/desktop install"
    [ -d "$LIC_ROOT/apps/desktop/node_modules" ] \
      || { warn "缺前端依赖，无法生成前端许可正文。下一步：pnpm -C apps/desktop install"; return 1; }
    ( cd "$LIC_ROOT/apps/desktop" && pnpm licenses list --prod --json ) > "$json" 2>/dev/null \
      || { warn "pnpm licenses list --prod --json 失败，无法生成前端许可正文"; return 1; }
  fi
  # 非空且能解析为对象才继续；A && B || C 在这里等价于 if ! (A && B)。
  # shellcheck disable=SC2015
  [ -s "$json" ] && jq -e 'type == "object"' "$json" >/dev/null 2>&1 \
    || { warn "前端许可清单不是有效 JSON：$json"; return 1; }

  {
    cat <<'HTML'
<h2 id="frontend-dependencies">前端生产依赖</h2>
<p>下列前端依赖随应用界面一起分发，版本由 <code>pnpm-lock.yaml</code> 锁定；许可正文取自各包自带的 LICENSE 文件，按内容去重。</p>
<table class="deps">
<thead><tr><th>包</th><th>版本</th><th>许可证</th></tr></thead>
<tbody>
HTML
    while IFS="$(printf '\t')" read -r lid name versions path; do
      [ -n "$name" ] || continue
      printf '<tr><td>%s</td><td>%s</td><td>%s</td></tr>\n' \
        "$(html_escape "$name")" "$(html_escape "$versions")" "$(html_escape "$lid")"
      licfile=""
      licfiles=""
      if [ -n "$path" ] && [ -d "$path" ]; then
        for c in LICENSE LICENSE.md LICENSE.txt LICENCE LICENCE.md COPYING; do
          if [ -f "$path/$c" ]; then licfiles="${licfiles}${path}/${c}
"; fi
        done
        if [ -z "$licfiles" ]; then
          for c in "$path"/LICENSE-* "$path"/LICENCE-* "$path"/COPYING-*; do
            if [ -f "$c" ]; then licfiles="${licfiles}${c}
"; fi
          done
        fi
      fi
      if [ -n "$licfiles" ]; then
        while IFS= read -r licfile; do
          [ -n "$licfile" ] || continue
          h="$(shasum -a 256 "$licfile" | awk '{print $1}')"
          if [ ! -f "$tdir/$h" ]; then
            cp "$licfile" "$tdir/$h" || { warn "无法读取前端许可正文 $licfile"; return 1; }
            printf '%s\n' "$h" >> "$tdir/order"
            printf '%s\n' "$lid" > "$tdir/$h.id"
          fi
          printf '%s %s\n' "$name" "$versions" >> "$tdir/$h.used"
        done <<EOF
$licfiles
EOF
      else
        no_text="${no_text}${no_text:+、}${name} ${versions}"
      fi
    done <<EOF
$(jq -r 'to_entries[] | .key as $lid | .value[] | [$lid, .name, (.versions | join("、")), (.paths[0] // "")] | @tsv' "$json" 2>/dev/null | sort -t "$(printf '\t')" -k2,2)
EOF
    cat <<'HTML'
</tbody>
</table>
<h2 id="frontend-license-texts">前端依赖许可正文</h2>
HTML
    while IFS= read -r h; do
      [ -n "$h" ] || continue
      printf '<section class="license" id="frontend-license-%s">\n<h3>%s</h3>\n<p class="used-by">使用包：%s</p>\n<pre class="license-text">' \
        "$(html_anchor "$h")" "$(html_escape "$(cat "$tdir/$h.id")")" \
        "$(html_escape "$(awk 'NR > 1 { printf "、" } { printf "%s", $0 }' "$tdir/$h.used")")"
      escape_file "$tdir/$h"
      printf '</pre>\n</section>\n'
    done < "$tdir/order"
    if [ -n "$no_text" ]; then
      printf '<p class="source">以下包未随附 LICENSE 文件，正文见其上游仓库：%s</p>\n' "$(html_escape "$no_text")"
    fi
  } > "$out" || { warn "写入前端许可正文 $out 失败"; return 1; }
  [ -s "$out" ] || { warn "前端许可正文为空"; return 1; }
}

run_notices() {
  need_cmd jq "brew install jq"
  [ -f "$MANIFEST" ] || { warn "缺少模型清单 $MANIFEST"; return 1; }
  [ -d "$ASSETS" ] || { warn "缺少随包许可正文目录 $ASSETS"; return 1; }
  jq -e '.schema_version == 2 and (.models | type == "array") and (.profiles | type == "object")' "$MANIFEST" >/dev/null 2>&1 \
    || { warn "$MANIFEST 不是 schema 2 清单（notices 需要结构化 license 与 profiles）"; return 1; }

  local out="${OUTPUT:-$LIC_ROOT/dist/licenses/third-party-notices.html}"
  local rust="$WORK_TMP/notices-rust.html" frontend="$WORK_TMP/notices-frontend.html" list="$WORK_TMP/license-files"
  : > "$list"
  generate_rust_notices "$rust" || return 1
  generate_frontend_notices "$frontend" || return 1

  local tmp="$out.tmp.$$"
  mkdir -p "$(dirname "$out")" || { warn "无法创建输出目录 $(dirname "$out")"; return 1; }
  # 整段先写入 ${tmp}，失败分支再删除它；不是对同一文件的并发读写。
  # shellcheck disable=SC2094
  {
    cat <<'HTML'
<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>第三方许可与署名</title>
<style>
body{font:14px/1.55 -apple-system,BlinkMacSystemFont,"PingFang SC","Helvetica Neue",sans-serif;max-width:1040px;margin:2rem auto;padding:0 1.25rem;color:#1d1d1f}
h1{font-size:1.6rem}h2{font-size:1.25rem;margin-top:2.2rem;border-top:1px solid #d2d2d7;padding-top:1rem}h3{font-size:1rem}
table{border-collapse:collapse;width:100%;margin:0.8rem 0;font-size:0.92rem}th,td{border:1px solid #d2d2d7;padding:0.45rem;text-align:left;vertical-align:top}
th{background:#f5f5f7}code{font-family:"SF Mono",Menlo,monospace;font-size:0.85em}
pre.license-text{white-space:pre-wrap;word-break:break-word;background:#f5f5f7;padding:0.8rem;border-radius:6px;font-size:0.82rem;max-height:36rem;overflow:auto}
.source,.used-by{color:#6e6e73;font-size:0.85rem}
</style>
</head>
<body>
<h1>第三方许可与署名</h1>
<p>本文件由 <code>scripts/gen-licenses.sh --notices</code> 在构建时生成，正文取自上游许可文件与依赖自带的 LICENSE，不由手工维护。</p>
<h2 id="models">模型与权重署名</h2>
<table>
<thead><tr><th>模型 / 组件</th><th>用途</th><th>许可证</th><th>版权与署名</th><th>来源</th><th>许可正文</th></tr></thead>
<tbody>
HTML
    local id purpose lid lname copyright notice url files f link
    while IFS="$(printf '\t')" read -r id purpose lid lname copyright notice url; do
      [ -n "$id" ] || continue
      if [ -z "$(printf '%s' "$notice" | tr -d '[:space:]')" ]; then
        warn "清单模型 ${id} 的 license.notice 为空"
        rm -f "$tmp"
        return 1
      fi
      files=""
      if [ "$id" != "driver" ]; then
        files="$(model_license_files "$id" "$lid")" || {
          warn "模型 ${id} 的许可 ${lid} 没有对应的正文文件映射（assets/licenses/）；新增模型时请同时补正文"
          rm -f "$tmp"
          return 1
        }
      fi
      link=""
      while IFS= read -r f; do
        [ -n "$f" ] || continue
        [ -s "$ASSETS/$f" ] || {
          warn "模型 ${id}（${lid}）需要随包正文 assets/licenses/${f}，但文件缺失或为空"
          rm -f "$tmp"
          return 1
        }
        grep -Fxq "$f" "$list" || printf '%s\n' "$f" >> "$list"
        [ -n "$link" ] && link="${link}、"
        link="${link}<a href=\"#license-$(html_anchor "$f")\">${f}</a>"
      done <<EOF
$files
EOF
      if [ -z "$link" ]; then
        if [ "$id" = "driver" ]; then
          link="不在本安装包内分发；官方安装包 All rights reserved，不得再分发"
        else
          warn "模型 ${id}（${lid}）没有可交付的许可正文"
          rm -f "$tmp"
          return 1
        fi
      fi
      printf '<tr><td><code>%s</code></td><td>%s</td><td><code>%s</code><br>%s</td><td>%s<br><small>%s</small></td><td><a href="%s">%s</a></td><td>%s</td></tr>\n' \
        "$(html_escape "$id")" "$(html_escape "$purpose")" "$(html_escape "$lid")" "$(html_escape "$lname")" \
        "$(html_escape "$copyright")" "$(html_escape "$notice")" "$(html_escape "$url")" "$(html_escape "$url")" "$link"
    done <<EOF
$(jq -r '.models[] | [.id, .purpose, .license.id, .license.name, (.license.copyright // ""), .license.notice, (.license.url // "")] | @tsv' "$MANIFEST")
EOF
    cat <<'HTML'
</tbody>
</table>
<h2 id="corpora">训练语料与版权署名</h2>
<ul>
HTML
    while IFS="$(printf '\t')" read -r id copyright notice; do
      [ -n "$id" ] || continue
      printf '<li><strong>%s</strong>：%s<br><span class="source">%s</span></li>\n' \
        "$(html_escape "$id")" "$(html_escape "$copyright")" "$(html_escape "$notice")"
    done <<EOF
$(jq -r '.models[] | [.id, (.license.copyright // ""), .license.notice] | @tsv' "$MANIFEST")
EOF
    cat <<'HTML'
</ul>
<h2 id="model-license-texts">模型许可正文</h2>
HTML
    while IFS= read -r f; do
      [ -n "$f" ] || continue
      printf '<section class="license" id="license-%s">\n<h2>%s</h2>\n<p class="source">随包正文：<code>assets/licenses/%s</code></p>\n<pre class="license-text">' \
        "$(html_anchor "$f")" "$(html_escape "$f")" "$(html_escape "$f")"
      escape_file "$ASSETS/$f"
      printf '</pre>\n</section>\n'
    done < "$list"
    cat "$rust"
    cat "$frontend"
    cat <<'HTML'
<p class="source">本安装包只包含上表标注为随包/可下载的模型与正文；BlackHole 官方安装包不在包内，也不得由本产品再分发。</p>
</body>
</html>
HTML
  } > "$tmp" || { warn "写入 $tmp 失败"; rm -f "$tmp"; return 1; }
  mv -f "$tmp" "$out" || { warn "替换 $out 失败"; rm -f "$tmp"; return 1; }
  say "notices 已生成：${out}（$(wc -c < "$out" | tr -d ' ') 字节；$(wc -l < "$list" | tr -d ' ') 份模型许可正文）"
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
    if [ "${FAKE_ABOUT_NOTICES:-0}" = "1" ]; then cp "$FAKE_DIR/notices-rust.html" "$out"; else cp "$FAKE_DIR/about.tsv" "$out"; fi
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
  mkdir -p "$root/spec"
  cat > "$root/spec/models-manifest.json" <<'JSON'
{"schema_version":2,"profiles":{"recommended":{"slots":{"vad":"alpha"}},"minimal":{"slots":{"vad":"alpha"}}},
 "models":[
  {"id":"alpha","name":"alpha","purpose":"vad","license":{"id":"MIT","notice":"alpha notice"}},
  {"id":"beta","name":"beta","purpose":"punct","license":{"id":"Apache-2.0","notice":"beta notice"}}]}
JSON
  # 夹具文档里的反引号是 Markdown 字面量，不做命令替换。
  # shellcheck disable=SC2016
  printf '# 第三方许可\n\n%s旧值 999%s\n\n## 2. 随包语音模型\n\n| 模型 / 组件 | 清单 id | 许可 | 用途与署名 |\n|---|---|---|---|\n| alpha | `alpha` | MIT | alpha notice |\n| beta | `beta` | Apache-2.0 | beta notice |\n\n## 3. 音频\n' "$MARK_BEGIN" "$MARK_END" > "$root/$DOC_REL"

  # shellcheck disable=SC2086
  lic() { env PATH="$bin:$PATH" LIC_ROOT="$root" FAKE_DIR="$fx" FAKE_DENY="${FAKE_DENY:-ok}" bash "$PTT_SELF" "$@"; }

  out="$(lic --write 2>&1)"; rc=$?
  [ "$rc" = 0 ] || { echo "  FAIL --write 退出码 ${rc}：$out"; ok=1; }
  [ -f "$root/$GENERATED_REL" ] || { echo "  FAIL --write 没有生成 $GENERATED_REL"; ok=1; }
  jq -e '.schema == "third-party-licenses/1" and .package_count == 2
         and (.packages | length) == 2
         and .packages[0] == {name: "alpha", version: "1.0.0", license: "MIT"}
         and .packages[1] == {name: "beta", version: "2.0.0", license: "Apache-2.0"}' \
    "$root/$GENERATED_REL" >/dev/null 2>&1 \
    || { echo "  FAIL 生成清单的 JSON 内容不符（schema / 计数 / packages）"; ok=1; }
  if grep -q '|' "$root/$GENERATED_REL" 2>/dev/null; then
    echo "  FAIL 生成清单仍是 Markdown 表格，应为 JSON"; ok=1
  fi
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
  case "$out" in *"不一致"*) : ;; *) echo "  FAIL about/tree 漂移没有说明「不一致」"; ok=1 ;; esac
  # 恢复
  printf 'alpha\t1.0.0\tMIT\nbeta\t2.0.0\tApache-2.0\nptt-core\t1.0.0\tApache-2.0\n' > "$fx/about.tsv"

  # 红：committed 生成清单过期
  printf 'stale\n' >> "$root/$GENERATED_REL"
  out="$(lic --check 2>&1)"; rc=$?
  [ "$rc" = 1 ] || { echo "  FAIL 清单过期应退出 1，实际 $rc"; ok=1; }
  case "$out" in *"过期"*) : ;; *) echo "  FAIL 清单过期没有提示「过期」"; ok=1 ;; esac
  out="$(lic --write 2>&1)"; rc=$?
  [ "$rc" = 0 ] || { echo "  FAIL 恢复过期清单失败：$out"; ok=1; }

  # 红：文档计数漂移
  cp "$root/$DOC_REL" "$T/doc.bak"
  sed -e "s/数量：2/数量：7/" "$T/doc.bak" > "$root/$DOC_REL"
  out="$(lic --check 2>&1)"; rc=$?
  [ "$rc" = 1 ] || { echo "  FAIL 文档计数漂移应退出 1，实际 $rc"; ok=1; }
  case "$out" in *"计数"*) : ;; *) echo "  FAIL 文档计数漂移没有提示「计数」"; ok=1 ;; esac
  cp "$T/doc.bak" "$root/$DOC_REL"

  # 无网络公告：退出 2 且明确“未检查”
  out="$(FAKE_DENY=offline lic --advisories 2>&1)"; rc=$?
  [ "$rc" = 2 ] || { echo "  FAIL advisories 无网络应退出 2，实际 $rc"; ok=1; }
  case "$out" in *"未联网"*"未检查"*) : ;; *) echo "  FAIL advisories 无网络没有明确「未检查」：$out"; ok=1 ;; esac
  out="$(FAKE_DENY=ok lic --advisories 2>&1)"; rc=$?
  [ "$rc" = 0 ] || { echo "  FAIL advisories 绿路径退出码 ${rc}：$out"; ok=1; }

  # ---- notices（验收 14）与清单/文档一致性（验收 16） ----
  nroot="$T/notices"; nman="$nroot/spec"; nassets="$nroot/assets/licenses"
  mkdir -p "$nman" "$nassets"
  cat > "$nman/models-manifest.json" <<'MANIFEST'
{
  "schema_version": 2,
  "profiles": {
    "recommended": { "slots": {
      "vad": "vad", "asr": "asr", "asr_stream": "asr_stream", "tts_en": "tts_vctk" } },
    "minimal": { "slots": { "vad": "vad", "asr": "asr" } }
  },
  "models": [
    { "id": "vad", "name": "vad", "purpose": "vad", "license": {
      "id": "MIT", "name": "MIT License", "url": "https://example.invalid/vad",
      "copyright": "Copyright (c) 2020-present Silero Team",
      "notice": "Silero VAD © Silero Team（MIT）" } },
    { "id": "asr", "name": "asr", "purpose": "asr", "license": {
      "id": "LicenseRef-FunASR-Model-License-1.1", "name": "FunASR Model License 1.1",
      "url": "https://example.invalid/asr", "copyright": "Copyright © FunASR",
      "notice": "SenseVoice-Small © FunAudioLLM / FunASR（FunASR Model License 1.1；代码 MIT）" } },
    { "id": "asr_stream", "name": "x-asr", "purpose": "asr_stream", "license": {
      "id": "Apache-2.0", "name": "Apache License 2.0", "url": "https://example.invalid/xasr",
      "copyright": "Copyright © Gilgamesh-J and X-ASR contributors",
      "notice": "X-ASR © Gilgamesh-J（Apache-2.0）" } },
    { "id": "tts_vctk", "name": "vits-vctk", "purpose": "tts", "license": {
      "id": "Apache-2.0", "name": "Apache License 2.0 + VCTK Corpus CC BY 4.0",
      "url": "https://example.invalid/vctk",
      "copyright": "VCTK Corpus © CSTR, University of Edinburgh；Kokoro 训练音频 © Koniwa tnc (CC BY 3.0) / SIWIS (CC BY 4.0)",
      "notice": "VITS-VCTK © csukuangfj（Apache-2.0）；VCTK Corpus © CSTR, University of Edinburgh（CC BY 4.0，已转换为 VITS）" } },
    { "id": "driver", "name": "BlackHole", "purpose": "driver", "license": {
      "id": "LicenseRef-BlackHole-Official-Binary-All-Rights-Reserved",
      "name": "BlackHole 官方安装包：All rights reserved",
      "url": "https://example.invalid/blackhole", "copyright": "Copyright © Existential Audio Inc.",
      "notice": "BlackHole 2ch 官方 pkg © Existential Audio Inc.（All rights reserved，不得再分发）" } }
  ]
}
MANIFEST
  printf 'SILERO MIT BODY\n' > "$nassets/Silero-MIT.txt"
  printf 'FUNASR MODEL BODY\n' > "$nassets/FunASR-Model-License-1.1.txt"
  printf 'APACHE BODY\n' > "$nassets/Apache-2.0.txt"
  printf 'VCTK CORPUS BODY\n' > "$nassets/VCTK-CC-BY-4.0.txt"
  printf '<h2 id="rust-dependencies">Rust 依赖许可正文</h2>\n<pre>RUST DEPENDENCY BODY</pre>\n' > "$fx/notices-rust.html"
  mkdir -p "$fx/fe-alpha" "$fx/fe-beta"
  printf 'ALPHA MIT BODY\n' > "$fx/fe-alpha/LICENSE"
  printf 'BETA ISC BODY\n' > "$fx/fe-beta/LICENSE.md"
  cat > "$fx/frontend.json" <<FRONTEND
{
  "MIT": [{"name": "alpha", "versions": ["1.0.0"], "paths": ["$fx/fe-alpha"]}],
  "ISC": [{"name": "beta", "versions": ["2.0.0"], "paths": ["$fx/fe-beta"]}]
}
FRONTEND
  cat > "$nroot/$DOC_REL" <<'DOC'
# 第三方许可（自检夹具）

<!-- GEN-LICENSES:COUNT -->Rust 第三方包数量：2（与 `cargo tree` 同目标、同 feature 集合的 union 一致）<!-- /GEN-LICENSES:COUNT -->

## 2. 随包语音模型

| 模型 / 组件 | 清单 id | 许可 | 用途与署名 |
|---|---|---|---|
| Silero VAD | `vad` | MIT | Silero VAD © Silero Team（MIT） |
| SenseVoice | `asr` | LicenseRef-FunASR-Model-License-1.1 | SenseVoice-Small © FunAudioLLM / FunASR（FunASR Model License 1.1；代码 MIT） |
| X-ASR | `asr_stream` | Apache-2.0 | X-ASR © Gilgamesh-J（Apache-2.0） |
| VITS-VCTK | `tts_vctk` | Apache-2.0 | VITS-VCTK © csukuangfj（Apache-2.0）；VCTK Corpus © CSTR, University of Edinburgh（CC BY 4.0，已转换为 VITS） |
| BlackHole | `driver` | LicenseRef-BlackHole-Official-Binary-All-Rights-Reserved | BlackHole 2ch 官方 pkg © Existential Audio Inc.（All rights reserved，不得再分发） |

## 3. 音频
DOC
  licn() { env PATH="$bin:$PATH" LIC_ROOT="$nroot" FAKE_DIR="$fx" FAKE_ABOUT_NOTICES=1 LIC_FRONTEND_JSON="$fx/frontend.json" bash "$PTT_SELF" "$@"; }

  out="$(licn --notices --output "$T/notices.html" 2>&1)"; rc=$?
  [ "$rc" = 0 ] || { echo "  FAIL --notices 退出码 ${rc}：$out"; ok=1; }
  for needle in \
    'Silero VAD © Silero Team' 'SenseVoice-Small © FunAudioLLM' 'X-ASR © Gilgamesh-J' \
    'VCTK Corpus © CSTR' 'Koniwa tnc' 'SIWIS' 'BlackHole 2ch 官方 pkg' \
    'SILERO MIT BODY' 'FUNASR MODEL BODY' 'APACHE BODY' 'VCTK CORPUS BODY' \
    'RUST DEPENDENCY BODY' '前端生产依赖' 'alpha' 'ALPHA MIT BODY' 'BETA ISC BODY'; do
    grep -Fq -- "$needle" "$T/notices.html" 2>/dev/null || { echo "  FAIL --notices 缺少：$needle"; ok=1; }
  done

  # 红：LicenseRef-* 没有正文文件 -> 退出 1，并点名缺哪份
  mv "$nassets/FunASR-Model-License-1.1.txt" "$T/funasr.bak"
  out="$(licn --notices --output "$T/notices-bad.html" 2>&1)"; rc=$?
  [ "$rc" = 1 ] || { echo "  FAIL LicenseRef 缺正文应退出 1，实际 $rc"; ok=1; }
  case "$out" in *"FunASR-Model-License-1.1.txt"*) : ;; *) echo "  FAIL LicenseRef 缺正文没有点名文件：$out"; ok=1 ;; esac
  mv "$T/funasr.bak" "$nassets/FunASR-Model-License-1.1.txt"

  # 红：模型 license.notice 为空 -> 退出 1
  cp "$nman/models-manifest.json" "$T/manifest.bak"
  jq '.models[1].license.notice = "  "' "$T/manifest.bak" > "$nman/models-manifest.json"
  out="$(licn --notices --output "$T/notices-empty.html" 2>&1)"; rc=$?
  [ "$rc" = 1 ] || { echo "  FAIL 空 notice 应退出 1，实际 $rc"; ok=1; }
  cp "$T/manifest.bak" "$nman/models-manifest.json"

  # 一致性：绿；删一条 notice 后红（验收 16）
  out="$(licn --check-docs 2>&1)"; rc=$?
  [ "$rc" = 0 ] || { echo "  FAIL --check-docs 绿路径退出码 ${rc}：$out"; ok=1; }
  cp "$nroot/$DOC_REL" "$T/notices-doc.bak"
  grep -v 'X-ASR © Gilgamesh-J' "$T/notices-doc.bak" > "$nroot/$DOC_REL" || true
  out="$(licn --check-docs 2>&1)"; rc=$?
  [ "$rc" = 1 ] || { echo "  FAIL 文档缺 notice 应退出 1，实际 $rc"; ok=1; }
  case "$out" in *"X-ASR"*) : ;; *) echo "  FAIL 文档漂移没有点名模型：$out"; ok=1 ;; esac
  cp "$T/notices-doc.bak" "$nroot/$DOC_REL"

  if [ "$ok" = 0 ]; then say "selftest OK"; return 0; fi
  warn "selftest 失败"
  return 1
}

if [ "$MODE" = "selftest" ]; then selftest; exit $?; fi
[ -n "$LIC_ROOT_ENV" ] || enter_root
prepare_work
RC=0
if [ "$NOTICES" = 1 ]; then run_notices || RC=$?; fi
if [ "$CHECK_DOCS" = 1 ]; then run_check_docs || RC=$?; fi
# 只给 --advisories / --notices / --check-docs 时不跑清单校验（避免无谓的 cargo-about）；
# 显式 --check/--write 才跑。
RUN_SUMMARY=0
if [ "$ADVISORIES" = 0 ]; then
  if [ "$NOTICES" = 0 ] && [ "$CHECK_DOCS" = 0 ]; then RUN_SUMMARY=1; fi
  if [ "$MODE_EXPLICIT" = 1 ]; then RUN_SUMMARY=1; fi
fi
if [ "$RUN_SUMMARY" = 1 ]; then
  case "$MODE" in
    check) run_check || RC=$? ;;
    write) run_write || RC=$? ;;
  esac
fi
if [ "$ADVISORIES" = 1 ]; then
  run_advisories || RC=$?
fi
exit "$RC"
