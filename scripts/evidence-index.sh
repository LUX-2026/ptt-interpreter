#!/usr/bin/env bash
# 用法: bash scripts/evidence-index.sh <证据目录> [选项]
#
# 扫一批真机证据（扁平目录），生成 索引.md，并把「说不清来历」的图判红。认的布局（当前批次的实际布局）：
#   图：任意 <名>.png（不假设张数、不假设命名）
#   原文：geometry-<屏>-<工具>.txt，工具 = screens / winframe / axextra，屏名不限，份数不限
#   报告：REPORT.md，每张图一个小节 —— `### N. `<图路径>`` 或单独一行的 `<图路径>`，
#         小节里用 `状态：…` / `数据来源：…`（可写在别的行里），批级 HEAD 写在头部
#
# 红项：
#   1) 目录里没有任何 geometry-*.txt 原文；
#   2) 有图，但报告里既没有它的小节、正文也没点名（有图无记录）；
#      拼图子图（07a/07b/07c 这类）只需在拼图小节里被点过名，沿用该小节的记录并在表里注明；
#   3) 小节里找不到「数据来源」行（真实 / 桩 + 对齐的 bindings.ts 类型名，见 PROCESS v88）；
#   4) 小节里写了完整的 md5 / sha256，但与实算不一致；
#   5) 报告记了某个图，目录里却没有这个文件（有记录无图）。
#
# 选项:
#   --out <file>        索引输出路径，默认 <证据目录>/索引.md
#   --report <file>     报告文件，默认 <证据目录>/REPORT.md
#   --md5 <md5|sha256>  摘要算法，默认 md5；没有 md5 工具时退到 shasum
#   --help, -h
#
# 输出：索引.md（图名 | 所属树 | md5 | 场景 | 数据来源行 | 是否桩）+ 终端汇总。
# 退出码：0 没有红项；1 有红项；2 用法错误。
set -euo pipefail

usage() {
  # 头部注释块以空行结束：打印到第一行非注释为止，不写死行号，改动头部就不会被截断。
  awk 'NR > 1 { if (/^#/) { sub(/^# ?/, ""); print; next } exit }' "$0"
}
die() { echo "evidence-index: $*" >&2; exit 2; }

DIR=""; OUT=""; REPORT=""; ALGO="md5"

while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --out) shift; [ $# -gt 0 ] || die "--out 需要参数"; OUT="$1" ;;
    --report) shift; [ $# -gt 0 ] || die "--report 需要参数"; REPORT="$1" ;;
    --md5) shift; [ $# -gt 0 ] || die "--md5 需要参数"; ALGO="$1" ;;
    --*) die "未知参数：$1" ;;
    *) [ -z "$DIR" ] || die "多余的参数：$1"; DIR="$1" ;;
  esac
  shift
done

[ -n "$DIR" ] || die "需要 <证据目录>（--help 看用法）"
[ -d "$DIR" ] || die "目录不存在：$DIR"
[ -n "$REPORT" ] || REPORT="$DIR/REPORT.md"
[ -n "$OUT" ] || OUT="$DIR/索引.md"

digest() { digest_algo "$ALGO" "$1"; }

digest_algo() {
  local algo="$1" file="$2"
  case "$algo" in
    md5)
      if command -v md5 >/dev/null 2>&1; then md5 -q "$file"
      elif command -v md5sum >/dev/null 2>&1; then md5sum "$file" | cut -d' ' -f1
      elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$file" | cut -d' ' -f1
      else die "没有 md5 / md5sum / shasum"; fi
      ;;
    sha256)
      if command -v shasum >/dev/null 2>&1; then shasum -a 256 "$file" | cut -d' ' -f1
      elif command -v sha256sum >/dev/null 2>&1; then sha256sum "$file" | cut -d' ' -f1
      else die "没有 shasum / sha256sum"; fi
      ;;
    *) die "未知算法：${algo}（md5 | sha256）" ;;
  esac
}

GEOMETRY=$(find "$DIR" -maxdepth 1 -type f -name 'geometry-*-*.txt' | sort)
GEOMETRY_COUNT=$(printf '%s\n' "$GEOMETRY" | grep -c . || true)
IMAGES=$(find "$DIR" -maxdepth 1 -type f -iname '*.png' | sort)

# 报告 -> TSV: 图名 <TAB> 场景(状态) <TAB> 数据来源 <TAB> 声明摘要
ROWS=$(mktemp); HOUSE_TMP=$(mktemp); TMP=$(mktemp)
trap 'rm -f "$ROWS" "$HOUSE_TMP" "$TMP"' EXIT

if [ -f "$REPORT" ]; then
  awk '
    function flush() {
      if (img == "") return
      if (state == "") state = (size == "" ? "—" : "尺寸 " size)
      if (src == "") src = "—"
      if (sum == "") sum = "—"
      print img "\t" state "\t" src "\t" sumalg "\t" sum
      img = ""; state = ""; src = ""; sum = ""; sumalg = ""; size = ""
    }
    function set_img(path) {
      gsub(/`/, "", path)
      sub(/.*\//, "", path)
      img = path
    }
    /^###/ {
      flush()
      line = $0
      if (match(line, /`[^`]*\.(png|jpg|jpeg|webp)`/)) set_img(substr(line, RSTART + 1, RLENGTH - 2))
      next
    }
    /^[[:space:]]*`[^`]*\.(png|jpg|jpeg|webp)`[[:space:]]*$/ {
      flush()
      line = $0
      if (match(line, /`[^`]*\.(png|jpg|jpeg|webp)`/)) set_img(substr(line, RSTART + 1, RLENGTH - 2))
      next
    }
    # 一行里可能写多个字段（状态：通过；数据来源：真实），逐个取完再进入下一行。
    img != "" && /(尺寸|size|状态|state|数据来源|source)[[:space:]]*[:：]/ {
      if (match($0, /(尺寸|size)[[:space:]]*[:：]/)) {
        s = substr($0, RSTART + RLENGTH); sub(/[；;].*$/, "", s); if (s != "") size = s
      }
      if (match($0, /(状态|state)[[:space:]]*[:：]/)) {
        s = substr($0, RSTART + RLENGTH); sub(/[；;].*$/, "", s); if (s != "") state = s
      }
      if (match($0, /(数据来源|source)[[:space:]]*[:：]/)) {
        s = substr($0, RSTART + RLENGTH)
        if (s != "") src = s
      }
      next
    }
    # 摘要：连同它声明的算法一起记，比较时用声明的那种算，不拿默认算法去对另一种摘要。
    img != "" && /(md5|sha256)[[:space:]]*[:：]/ {
      if (match($0, /(md5|sha256)[[:space:]]*[:：]/)) {
        alg = tolower(substr($0, RSTART, RLENGTH)); sub(/[[:space:]]*[:：].*$/, "", alg)
        s = substr($0, RSTART + RLENGTH); sub(/^[[:space:]]*`?/, "", s); sub(/[^0-9a-fA-F].*$/, "", s)
        if (length(s) >= 32) { sum = tolower(s); sumalg = alg }
      }
      next
    }
    END { flush() }
  ' "$REPORT" > "$ROWS"
fi

HOUSE_TREE=$(grep -oE 'HEAD[[:space:]]*`[0-9a-f]{7,40}`' "$REPORT" 2>/dev/null | head -1 | grep -oE '[0-9a-f]{7,40}' || true)
[ -n "$HOUSE_TREE" ] || HOUSE_TREE="—"

RED=0
COUNT=0

{
  echo "# 证据索引"
  echo
  echo "目录：\`$DIR\`　算法：\`$ALGO\`　所属树：\`$HOUSE_TREE\`　生成时间：$(date '+%Y-%m-%d %H:%M:%S')"
  echo
  echo "| 图名 | 所属树 | $ALGO | 场景 | 数据来源行 | 是否桩 |"
  echo "| --- | --- | --- | --- | --- | --- |"
} > "$TMP"

if [ "$GEOMETRY_COUNT" -eq 0 ]; then
  echo "× 目录里没有任何 geometry-*-{screens,winframe,axextra}.txt 原文" >&2
  RED=$((RED + 1))
fi

while IFS= read -r img; do
  [ -z "$img" ] && continue
  COUNT=$((COUNT + 1))
  name=$(basename "$img")
  sum=$(digest "$img")
  row=$(awk -F'\t' -v n="$name" '$1 == n { print; exit }' "$ROWS")
  sub_note=""
  if [ -z "$row" ]; then
    # 拼图子图（如 07a/07b/07c）：没有自己的小节，但在某张小节的正文里被点名。
    # 按「名首段」（07a-panel-builtin -> 07a）在报告里找第一次出现，沿用所在小节的记录。
    key="${name%%.*}"; key="${key%%-*}"
    if [ -f "$REPORT" ]; then
      lineno=$(LC_ALL=C grep -n "\`$key\`" "$REPORT" 2>/dev/null | head -1 | cut -d: -f1 || true)
      if [ -n "$lineno" ]; then
        sec=$(awk -v target="$lineno" '
          /^###/ && match($0, /`[^`]*\.(png|jpg|jpeg|webp)`/) {
            h = substr($0, RSTART + 1, RLENGTH - 2); sub(/.*\//, "", h); cur = h
          }
          NR == target { print cur; exit }
        ' "$REPORT")
        [ -n "$sec" ] && row=$(awk -F'\t' -v n="$sec" '$1 == n { print; exit }' "$ROWS")
        [ -n "$row" ] && sub_note="（拼图子图，记录见「${sec}」小节）"
      fi
    fi
  fi
  if [ -z "$row" ]; then
    echo "× 有图无记录：${name}（${REPORT} 里没有这张图的小节，正文也没点名）" >&2
    RED=$((RED + 1))
    printf '| `%s` | %s | `%s` | — | — | — |\n' "$name" "$HOUSE_TREE" "$sum" >> "$TMP"
    continue
  fi
  state=$(printf '%s' "$row" | cut -f2)
  src=$(printf '%s' "$row" | cut -f3)
  sumalg=$(printf '%s' "$row" | cut -f4)
  want=$(printf '%s' "$row" | cut -f5)
  # 拼图子图沿用状态与来源，但不沿用别的文件的摘要，只认它自己算出来的值。
  [ -n "$sub_note" ] && want="—"
  is_stub="否"
  case "$src" in
    *无桩*|*非桩*|*不含桩*) ;;                        # 明确写了无桩，不算桩
    *桩*|*stub*|*Stub*) is_stub="桩" ;;
  esac
  if [ "$src" = "—" ]; then
    echo "× 缺数据来源行：${name}" >&2
    RED=$((RED + 1))
  fi
  if [ "$want" != "—" ] && [ "$sumalg" != "—" ]; then
    got=$(digest_algo "$sumalg" "$img" | tr 'A-F' 'a-f')
    if [ "$want" != "$got" ]; then
      echo "× ${sumalg} 对不上：${name}（报告 ${want} / 实算 ${got}）" >&2
      RED=$((RED + 1))
      sum="${sum}（报告 ${want}）"
    fi
  fi
  printf '| `%s` | %s | `%s` | %s | %s | %s |\n' "$name" "$HOUSE_TREE" "$sum" "${state}${sub_note}" "$src" "$is_stub" >> "$TMP"
done <<< "$IMAGES"

# 反向：报告记了、目录里没有
while IFS= read -r row; do
  [ -z "$row" ] && continue
  rname=$(printf '%s' "$row" | cut -f1)
  [ -f "$DIR/$rname" ] && continue
  echo "× 有记录无图：${rname}（${REPORT} 记了它，目录里没有这张图）" >&2
  RED=$((RED + 1))
done < "$ROWS"

{
  echo
  echo "共 ${COUNT} 张图、${GEOMETRY_COUNT} 份几何原文，红项 ${RED}。"
} >> "$TMP"

mv "$TMP" "$OUT"
trap - EXIT
rm -f "$ROWS" "$HOUSE_TMP"

echo "索引：$OUT"
echo "共 ${COUNT} 张图、${GEOMETRY_COUNT} 份几何原文，红项 ${RED}"
if [ "$RED" -gt 0 ]; then
  echo "有不合规证据：先补记录 / 来源行 / 重拍，再交" >&2
  exit 1
fi
echo "图、几何原文、数据来源行齐全"
