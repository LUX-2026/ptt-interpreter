#!/usr/bin/env bash
# 契约漂移双向对照：代码注册表 ↔ spec，四类。由 scripts/check-contracts.sh 调用，也可单独运行。
# 用法：bash scripts/check-contract-drift.sh [--help]    环境变量：DRIFT_ROOT=指向另一棵目录树（测试用 fixture/临时副本；默认仓库根）
# ①命令：ipc.rs 的 collect_commands! ↔ spec/ipc（索引页+分册合集）；代码命令必须被 spec 提及，spec“命令”表里的命令必须在代码里有注册。
# 已知盲区（④，P3-v2-09-7，登记 N-025）：动态拼接的配置键（如 "devices.${name}"、format! 拼出的键）不是字面量，本脚本识别不到，相关键的漂移只能靠审查发现。
# ②事件：event_name/event_struct! 的事件名 ↔ spec/ipc 事件表 ↔ 前端 events.X.listen；“发了没人听”须豁免登记。
# ③错误码：非测试代码里的 "E_*" ↔ spec/errors.md（双向）。
# ④配置键：非测试代码里的 "a.b.c"/"/a/b/c" 配置键必须在 config.schema.json；设置页写入却无读者、schema 叶子键全仓无读者的，须豁免登记。读者按“完整键路径/类型化字段访问”识别（R1–R5，细则见脚本中“读者识别”段注释），不再用“叶子词在全仓出现过”。
# 豁免清单：scripts/contract-exemptions.txt（每条：类别 名字 # 理由；类别见该文件头；过期豁免与无理由豁免都算失败）。维护规则见本文件头。
# 只读、不联网；依赖 jq、awk、grep、find。退出码：0 一致；1 有漂移（FAIL: 行）；2 用法错误/缺依赖/缺文件。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
SELFTEST=0
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --selftest) SELFTEST=1 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
ROOT="${DRIFT_ROOT:-$PTT_ROOT}"
[ -d "$ROOT" ] || need_user "DRIFT_ROOT 不是目录：$ROOT"
# 过滤器在脚本自己所在的仓库树里（DRIFT_ROOT 只换被测目录树，不换工具）
STRIP_PY="$PTT_ROOT/scripts/lib/strip_rust_nontest.py"
[ -f "$STRIP_PY" ] || need_user "缺少 ${STRIP_PY}（Rust 非测试源码过滤器；git status 看是否被误删）"

# R5 的 awk 过滤器只在这里写一份：主检查与 --selftest 共用，避免两边语义走样。
write_ts_typed_awk() {
cat > "$1" <<'AWK'
BEGIN { SEP = sprintf("%c", 30); while ((getline l < keys) > 0) { split(l, p, "\t"); n++; K[n] = p[1]; T[n] = p[2]; L[n] = p[4] } }
function flush(  i) { for (i = 1; i <= n; i++) if ((L[i] in acc) && (T[i] in wd)) print K[i]; delete acc; delete wd }
# Rust 输入先过 strip_rust_nontest.py --separator：保留“单文件累计”的文件边界。
# 边界处要连 skip 一起清掉：字段形态的 #[cfg(test)]（如 `#[cfg(test)] _serial: ..`）会被 strip 原样输出，
# 若不清，后续文件的字段/词表会一直停在跳过状态，R5 共现读者整批丢失（曾是 speak.guard 误报的根因）。
$0 == SEP { flush(); skip = 0; next }
FNR == 1 && NR > 1 { flush(); skip = 0 }
/^[[:space:]]*#\[cfg\(test\)\]/ { skip = 1; next }
# strip 只留下“字段/参数形态”的 #[cfg(test)]（item 形态连属性带块一起删掉）。属性修饰的是紧接着的
# 那一行，所以跳过中间的空行/注释/其它属性后，在被修饰行结束时复位；不能像旧实现那样遮住文件余下部分。
skip {
  if ($0 ~ /^[[:space:]]*(#|\/\/|\/\*|\*|$)/) next
  skip = 0
  next
}
{
  line = $0
  while (match(line, /\.[a-z_0-9]+/)) { acc[substr(line, RSTART + 1, RLENGTH - 1)] = 1; line = substr(line, RSTART + RLENGTH) }
  line = $0
  while (match(line, /\[[\047"][a-z_0-9]+[\047"]\]/)) { acc[substr(line, RSTART + 2, RLENGTH - 4)] = 1; line = substr(line, RSTART + RLENGTH) }
  line = $0
  while (match(line, /[A-Za-z_0-9]+/)) { wd[substr(line, RSTART, RLENGTH)] = 1; line = substr(line, RSTART + RLENGTH) }
}
END { flush() }
AWK
}

# 门禁自检（#107/#121/PR #154 复查）：字段形态与块形态的 #[cfg(test)] 之后，R5 仍必须看到生产代码里的
# 配置键读者；块形态里的读者不得被当成生产读者（否则是假绿）。另覆盖：同名字段（union:）不被当 item、
# 括号定界的 macro_rules 按同种定界符配平、同行块闭合后的剩余生产代码不被丢掉。
selftest() {
  local w got missing
  w="$(mktemp -d)"
  trap 'rm -r "$w"' RETURN
  write_ts_typed_awk "$w/ts_typed.awk"
  printf 'speak.max_record_s\tspeak\tmax_record\tmax_record_s\nspeak.block_only_s\tspeak\tblock\tblock_only_s\nspeak.union_after_s\tspeak\tunion_after\tunion_after_s\nspeak.macro_after_s\tspeak\tmacro_after\tmacro_after_s\nspeak.same_line_after_s\tspeak\tsame_line_after\tsame_line_after_s\nspeak.same_line_test_s\tspeak\tsame_line_test\tsame_line_test_s\n' > "$w/keys"
  cat > "$w/fixture.rs" <<'RS'
use ptt_config::speak;

struct Guard {
    #[cfg(test)]
    serial: u8,
}

fn read(c: &Cfg) {
    // 块形态的 #[cfg(test)]：整块是测试代码，里面的 block_only_s 不算生产读者。
    #[cfg(test)]
    {
        let _ = c.speak.max_record_s;
        let _ = c.speak.block_only_s;
    }
    let _ = c.speak.max_record_s;
}

// 字段名恰好是 item 关键字（union:）：只丢该字段，后面的生产读者必须保留。
struct UnionField {
    #[cfg(test)]
    union: u8,
}

fn after_union(c: &Cfg) {
    let _ = c.speak.union_after_s;
}

// 括号定界的 macro_rules：按同种定界符配平，后面的生产读者必须保留。
#[cfg(test)]
macro_rules! helper (
    () => (42);
);

fn after_macro(c: &Cfg) {
    let _ = c.speak.macro_after_s;
}

// 同行块形态：块闭合之后的剩余生产代码必须保留，块内的读者仍不得计入。
fn after_same_line_block(c: &Cfg) {
    #[cfg(test)] { let _ = c.speak.same_line_test_s; } let _ = c.speak.same_line_after_s;
}
RS
  got="$(python3 "$STRIP_PY" --separator < "$w/fixture.rs" | awk -v keys="$w/keys" -f "$w/ts_typed.awk")"
  missing=""
  for k in speak.max_record_s speak.union_after_s speak.macro_after_s speak.same_line_after_s; do
    printf '%s\n' "$got" | grep -qx "$k" || missing="$missing $k"
  done
  if [ -n "$missing" ]; then
    echo "FAIL: 自检未通过——#[cfg(test)] 之后的读者没有被 R5 计入（缺：${missing# }；实际输出：${got:-空}）" >&2
    return 1
  fi
  for k in speak.block_only_s speak.same_line_test_s; do
    if printf '%s\n' "$got" | grep -qx "$k"; then
      echo "FAIL: 自检未通过——#[cfg(test)] 块里的读者被当成生产读者（多出：${k}；实际输出：${got:-空}）" >&2
      return 1
    fi
  done
  echo "check-contract-drift selftest: OK（字段/块/括号 macro/同行块形态的 #[cfg(test)] 均按测试代码处理）"
}

cd "$ROOT" || die "无法进入 $ROOT"
need_cmd jq "brew install jq"
need_cmd python3 "python3 随 Xcode CLT 提供：xcode-select --install"
export LC_ALL=C
if [ "$SELFTEST" = 1 ]; then
  selftest
  exit 0
fi
for f in spec/ipc.md spec/errors.md spec/config.schema.json apps/desktop/src-tauri/src/ipc.rs scripts/contract-exemptions.txt; do
  [ -f "$f" ] || need_user "缺少漂移检查依赖的文件 ${f}（git status 看是否被误删/移动）"
done
make_tmp_dir W
fail=0
# judge 在 $(...) 子 shell 里调用，fail 变量带不出来，所以另用标记文件
err() { echo "FAIL: $*"; fail=1; : > "$W/failed"; }

# ---------- 豁免清单解析：EX/<类别> = 排序后的名字；无理由的行直接失败
mkdir -p "$W/ex"
while IFS= read -r line || [ -n "$line" ]; do
  case "$line" in ''|'#'*) continue ;; esac
  body="${line%%#*}"; reason=""
  case "$line" in *'#'*) reason="${line#*#}" ;; esac
  set -- $body
  [ $# -ge 2 ] || { err "contract-exemptions.txt 行格式应为“类别 名字 # 理由”：$line"; continue; }
  [ -n "$(printf '%s' "$reason" | tr -d '[:space:]')" ] || err "contract-exemptions.txt 的 $1 $2 没写理由（# 后写原因与审计编号/批号）"
  # 名字以 ? 开头 = 已知假阳性：该键仍参与豁免（如实登记欠账），但“豁免已过期”不报错。
  # 用在检查启发式会误判为“已有读者”的键上（如 R5 同文件共现），避免为让门禁变绿而删掉欠账登记。
  name="$2"
  case "$name" in '?'*) name="${name#?}"; echo "$name" >> "$W/ex/$1.stale" ;; esac
  echo "$name" >> "$W/ex/$1"
done < scripts/contract-exemptions.txt
for f in "$W"/ex/*; do [ -f "$f" ] && { sort -u "$f" > "$f.s"; mv "$f.s" "$f"; }; done
# 合法类别
for f in "$W"/ex/*; do
  [ -f "$f" ] || continue
  case "$(basename "$f")" in *.stale) continue ;; esac
  case "$(basename "$f")" in cmd-nospec|spec-cmd-nocode|ev-nospec|spec-ev-nocode|ev-nolistener|err-nospec|spec-err-nocode|cfg-nospec|cfg-noreader|cfg-fe-noreader) ;; *) err "contract-exemptions.txt 有未知类别 $(basename "$f")" ;; esac
done
# 用法：judge 类别 描述 违规集合文件 ——违规且未豁免 → FAIL；豁免却不再违规 → FAIL（过期，须删）；输出 N=条数
judge() {
  local cat="$1" what="$2" found="$3" ex="$W/ex/$1" n x
  [ -f "$ex" ] || : > "$ex"
  sort -u "$found" > "$found.s"
  for n in $(comm -23 "$found.s" "$ex"); do err "${what}：${n}（修契约或代码；确属已知例外则登记到 scripts/contract-exemptions.txt 的 ${cat}，并写理由）" >&2; done
  local stale="$ex.stale"; [ -f "$stale" ] || : > "$stale"
  comm -13 "$found.s" "$ex" > "$W/stale_cand"
  for x in $(comm -23 "$W/stale_cand" "$stale"); do err "contract-exemptions.txt 的 $cat $x 已过期（不再违规）：请从豁免清单删除" >&2; done
  echo "$(wc -l < "$found.s" | tr -d ' ') $(wc -l < "$ex" | tr -d ' ')"
}

# ---------- 源码集合（非测试）：crates + app 后端 + 前端；去掉 tests/、*.test.ts、tests.rs、bindings.ts；Rust 文件只跳过被 #[cfg(test)] 修饰的那一个 item
find crates apps/desktop/src-tauri/src apps/desktop/src -type f \( -name '*.rs' -o -name '*.ts' -o -name '*.svelte' \) \
  -not -path '*/tests/*' -not -path '*/node_modules/*' -not -path '*/target/*' -not -name '*.test.ts' -not -name 'tests.rs' -not -name '*_tests.rs' -not -name bindings.ts 2>/dev/null | sort > "$W/files"
# 提速（本机进程创建慢）：不再每个文件起一次过滤器，而是对文件清单各一次调用（xargs 分批）。
# Rust 非测试源码由 scripts/lib/strip_rust_nontest.py 过滤：只丢 #[cfg(test)] 修饰的那个 item（块结构配平），
# 绝不截断该 item 之后的生产代码（P-57③：文件中部放一个测试辅助函数曾遮住后面的配置键读者）。
grep '\.rs$' "$W/files" > "$W/f_rs" || true
grep -v '\.rs$' "$W/files" > "$W/f_other" || true
grep '^apps/desktop/src/' "$W/f_other" > "$W/f_fe" || true
grep -vE '/scene\.rs$|/scene/|/preset\.rs$|/migrate\.rs$|/config\.rs$|/config_io\.rs$' "$W/f_rs" > "$W/f_rs_readers" || true
{ xargs python3 "$STRIP_PY" < "$W/f_rs"; xargs cat < "$W/f_other"; } > "$W/all.txt" 2>/dev/null || true
xargs python3 "$STRIP_PY" < "$W/f_rs_readers" > "$W/rs_readers.txt" 2>/dev/null || true
xargs cat < "$W/f_fe" > "$W/fe.txt" 2>/dev/null || true
{
  cat spec/ipc.md
  for f in spec/ipc/*.md; do
    [ -f "$f" ] || continue
    # 分册是切分产物（第 3 行为 `> 主题：` 元数据行）时去掉 4 行分册头再接：
    # 表格被切到两个分册时行仍连续，否则续表行因“表头在上一分册”漏解析。
    if sed -n 3p "$f" | grep -q '^> 主题：'; then tail -n +5 "$f"; else cat "$f"; fi
  done
} > "$W/ipc_all.txt"

# ================= ① 命令 =================
awk '/collect_commands!\[/{f=1;next} f&&/^[[:space:]]*\]\)/{f=0} f' apps/desktop/src-tauri/src/ipc.rs | grep -oE '[a-z_0-9]+,?[[:space:]]*$' | tr -d ', ' | sort -u > "$W/code_cmds" || true
[ -s "$W/code_cmds" ] || err "没有从 ipc.rs 的 collect_commands! 解析出任何命令（注册宏写法变了？）"
# 事件名（先算，命令对照也要用：spec“命令”表里偶有事件行）
{ grep -hoE 'event_name = "[a-z_0-9]+"' apps/desktop/src-tauri/src/*.rs 2>/dev/null | grep -oE '"[a-z_0-9]+"' | tr -d '"'
  grep -hE '^event_struct!\([A-Za-z]+, "[a-z_0-9]+"' apps/desktop/src-tauri/src/*.rs | grep -oE '"[a-z_0-9]+"' | tr -d '"'
  awk '/^event_struct!\($/{getline;getline;print}' apps/desktop/src-tauri/src/*.rs | grep -oE '"[a-z_0-9]+"' | tr -d '"'
} | grep -vx 'ev' | sort -u > "$W/code_ev" || true
[ -s "$W/code_ev" ] || err "没有解析出任何事件名（event_name/event_struct! 写法变了？）"
# 提速：“grep -qw 名字 文件”逐条循环改为一次性取词集合再 comm（词字符 [A-Za-z0-9_] 与 grep -w 一致，结果等价）
grep -oE '[A-Za-z0-9_]+' "$W/ipc_all.txt" | sort -u > "$W/ipc_words"
comm -23 "$W/code_cmds" "$W/ipc_words" > "$W/v1"
r1=$(judge cmd-nospec "代码注册了命令但 spec/ipc 完全没提及" "$W/v1")
# spec 命令表（表头“| 命令 |”）→ 代码：仅检查含下划线的完整命令名（“a / b”缩写形式里的短名不检查）
awk '/^\| 命令/{t=1;next} t&&/^\|[-| ]+\|$/{next} t&&/^\|/{print;next} {t=0}' "$W/ipc_all.txt" | sed -E 's/^\| *([^|]*) *\|.*/\1/' | tr '/' '\n' | tr -d ' `' | grep -E '^[a-z]+(_[a-z0-9]+)+$' | sort -u > "$W/spec_cmds" || true
comm -23 "$W/spec_cmds" "$W/code_cmds" | comm -23 - "$W/code_ev" > "$W/v2"
r2=$(judge spec-cmd-nocode "spec 命令表登记了命令但代码没有注册" "$W/v2")

# ================= ② 事件 =================
comm -23 "$W/code_ev" "$W/ipc_words" > "$W/v3"
r3=$(judge ev-nospec "代码发了事件但 spec/ipc 完全没提及" "$W/v3")
awk '/^\| *type *\|/{t=1;next} t&&/^\|[-| ]+\|$/{next} t&&/^\|/{print;next} {t=0}' "$W/ipc_all.txt" | sed -E 's/^\| *([^|]*) *\|.*/\1/' | tr -d ' `' | grep -E '^[a-z]+(_[a-z0-9]+)*$' | sort -u > "$W/spec_evs" || true
comm -23 "$W/spec_evs" "$W/code_ev" > "$W/v4"
r4=$(judge spec-ev-nocode "spec 事件表登记了事件但代码没有（改名/未实现）" "$W/v4")
# 前端监听：bindings.ts 的 events 表（驼峰→事件名）与前端非测试代码对 events.X 的引用，另认 listen("name")
sed -n '/^export const events/,/^};/p' apps/desktop/src/lib/bindings.ts 2>/dev/null | grep makeEvent | sed -E 's/^[[:space:]]*([a-zA-Z0-9]+):.*\("([a-z_0-9]+)"\).*/\1 \2/' > "$W/evmap" || true
[ -s "$W/evmap" ] || err "没有从 apps/desktop/src/lib/bindings.ts 解析出 events 表（bindings 由 tauri-specta 生成，勿手改）"
grep -oE '\bevents\.[a-zA-Z0-9]+' "$W/fe.txt" | sed 's/events\.//' | sort -u > "$W/fe_camel" || true
: > "$W/fe_ev"
while IFS= read -r c; do grep "^$c " "$W/evmap" | cut -d' ' -f2 >> "$W/fe_ev" || true; done < "$W/fe_camel"
grep -hoE '\b(listen|once)(<[^>(]*>)?\([[:space:]]*["'"'"'][a-z_0-9]+["'"'"']' "$W/fe.txt" | grep -oE '["'"'"'][a-z_0-9]+["'"'"']' | tr -d "\"'" >> "$W/fe_ev" || true
sort -u "$W/fe_ev" -o "$W/fe_ev"
: > "$W/v5"; comm -23 "$W/code_ev" "$W/fe_ev" > "$W/v5"
r5=$(judge ev-nolistener "后端发了事件但前端无任何监听（发了没人听）" "$W/v5")
for e in $(comm -13 "$W/code_ev" "$W/fe_ev"); do err "前端监听了后端不存在的事件：$e"; done

# ================= ③ 错误码 =================
grep -oE '^\| (E_[A-Z_0-9]+) \|' spec/errors.md | grep -oE 'E_[A-Z_0-9]+' | sort -u > "$W/spec_err" || true
[ -s "$W/spec_err" ] || err "spec/errors.md 里没有解析出任何错误码（表格格式变了？）"
grep -hoE '"E_[A-Z_0-9]+"' "$W/all.txt" | tr -d '"' | sort -u > "$W/code_err" || true
comm -23 "$W/code_err" "$W/spec_err" > "$W/v6"
r6=$(judge err-nospec "代码用了错误码但 spec/errors.md 没有" "$W/v6")
comm -13 "$W/code_err" "$W/spec_err" > "$W/v7"
r7=$(judge spec-err-nocode "spec/errors.md 登记了错误码但非测试代码从未出现" "$W/v7")

# ================= ④ 配置键 =================
jq -r '[paths|select(length>=2 and .[-2]=="properties")|map(select(.!="properties"))|join(".")]|.[]' spec/config.schema.json | sort -u > "$W/sk"
jq -r '.properties|keys[]' spec/config.schema.json > "$W/top"
[ -s "$W/sk" ] && [ -s "$W/top" ] || err "没有从 config.schema.json 解析出配置键"
TOPRE=$(paste -sd'|' "$W/top")
{ grep -hoE "\"($TOPRE)(\.[a-z_0-9]+)+\"" "$W/all.txt" | tr -d '"'
  grep -hoE "\"/($TOPRE)(/[a-z_0-9]+)+\"" "$W/all.txt" | tr -d '"' | sed 's#^/##; s#/#.#g'
} | sort -u > "$W/code_keys" || true
: > "$W/v8"; comm -23 "$W/code_keys" "$W/sk" > "$W/v8"
# schema 里的 map 容器（additionalProperties 下的动态键）与 group 前缀不算漂移：键本身或它的某个前缀是 schema 键即可
: > "$W/v8b"
for k in $(cat "$W/v8"); do
  p="$k"; ok=0
  while [ "${p%.*}" != "$p" ]; do p="${p%.*}"; grep -qx -- "$p" "$W/sk" && jq -e --arg p "$p" 'getpath(($p|split(".")|map(["properties",.])|add)) | (.additionalProperties|type)=="object" or (.items|type)=="object"' spec/config.schema.json >/dev/null 2>&1 && { ok=1; break; }; done
  [ $ok = 1 ] || echo "$k" >> "$W/v8b"
done
r8=$(judge cfg-nospec "代码读写的配置键不在 spec/config.schema.json" "$W/v8b")
# ---- 读者识别（按“完整键路径 / 类型化字段访问”，不再用“叶子名在全仓出现过就算有读者”——通用词如 anchor/mode 会让过期豁免被判违规、漏掉真实欠账）
# 读者来源（只认下面这些证据）：
#   R1 Rust 非测试读者里的完整键路径字面量（"a.b.c" 或 JSON 指针 "/a/b/c"；不含 config.rs/config_io.rs/scene.rs/preset.rs/migrate.rs——映射/迁移层不算读者）
#   R2 Rust 类型化读取：键的完整路径出现在映射层（config.rs/config_io.rs，经 get_*("a.b.c") 装进类型化结构），且读者代码里有同名字段访问 `.叶子` 或 `.父段_叶子`（方法调用 `.x(` 不算）
#   R3 前端读者：lib/settings/（设置页=写入方）之外的前端非测试文件里，同一文件同时出现顶层段名与属性访问 `.叶子`/`["叶子"]`（如字幕窗 windows/overlay/config.ts 的 o.auto_fade；纯展示项没有 Rust 读者属正常）
#   R4（仅零读者判定用）lib/settings/ 之外的前端文件里出现完整键路径字面量（快捷操作/字幕窗按键读取；无法区分读写，宽松认作读者）
# 已知盲区：字段名与键叶子不同（如 devices.tts_out → tts_out_uid）、整段 serde 反序列化、动态拼接键——只能豁免登记并写明读者位置。
{ grep -hoE "\"($TOPRE)(\.[a-z_0-9]+)+\"" "$W/rs_readers.txt" | tr -d '"'
  grep -hoE "\"/($TOPRE)(/[a-z_0-9]+)+\"" "$W/rs_readers.txt" | tr -d '"' | sed 's#^/##; s#/#.#g'
} | sort -u > "$W/rs_read" || true
awk -F. 'NF>=2 {print $0 "\t" $1 "\t" $(NF-1) "\t" $NF}' "$W/sk" > "$W/sk_parts"
grep -E '/config\.rs$|/config_io\.rs$' "$W/f_rs" > "$W/f_rs_mapper" || true
: > "$W/rs_mapper.txt"
if [ -s "$W/f_rs_mapper" ]; then xargs python3 "$STRIP_PY" < "$W/f_rs_mapper" > "$W/rs_mapper.txt" 2>/dev/null || true; fi
{ grep -hoE "\"($TOPRE)(\.[a-z_0-9]+)+\"" "$W/rs_mapper.txt" | tr -d '"'
  grep -hoE "\"/($TOPRE)(/[a-z_0-9]+)+\"" "$W/rs_mapper.txt" | tr -d '"' | sed 's#^/##; s#/#.#g'
} | sort -u > "$W/map_keys" || true
grep -hoE '\.[a-z_0-9]+([^a-z_0-9(]|$)' "$W/rs_readers.txt" | sed -E 's/^\.([a-z_0-9]+).*/\1/' | sort -u > "$W/rs_fields" || true
awk -F'\t' 'FILENAME==ARGV[1]{m[$0]=1; next} FILENAME==ARGV[2]{f[$0]=1; next} ($1 in m) && (($4 in f) || (($3 "_" $4) in f)) {print $1}' "$W/map_keys" "$W/rs_fields" "$W/sk_parts" | sort -u > "$W/rs_typed" || true
grep -v '/lib/settings/' "$W/f_fe" > "$W/f_fe_reader" || true
write_ts_typed_awk "$W/ts_typed.awk"
: > "$W/fe_typed"; : > "$W/fe_lit"
if [ -s "$W/f_fe_reader" ]; then
  xargs awk -v keys="$W/sk_parts" -f "$W/ts_typed.awk" < "$W/f_fe_reader" 2>/dev/null | sort -u > "$W/fe_typed" || true
  xargs cat < "$W/f_fe_reader" 2>/dev/null | grep -hoE "['\"]($TOPRE)(\.[a-z_0-9]+)+['\"]" | tr -d "'\"" | sort -u > "$W/fe_lit" || true
fi
# 前端设置页写入的键（schema 内）→ 须有读者：R1/R2（Rust）或 R3（前端字幕窗等展示项读者）
grep -hoE "['\"]($TOPRE)(\.[a-z_0-9]+)+['\"]" "$W/fe.txt" | tr -d "'\"" | sort -u > "$W/fe_keys" || true
comm -12 "$W/fe_keys" "$W/sk" > "$W/fe_in"
sort -u "$W/rs_read" "$W/rs_typed" "$W/fe_typed" > "$W/readers_fe"
comm -23 "$W/fe_in" "$W/readers_fe" > "$W/v9"
r9=$(judge cfg-fe-noreader "设置页/前端写入的配置键没有读者（Rust 完整路径/类型化字段读取，或前端字幕窗等的属性读取）——改了无效" "$W/v9")
# schema 叶子键零读者：R1–R4 都没有，且叶子名也不是“代码（非注释）里出现过的区分度足够的标识符”（含下划线的多词名，如 jitter_buffer_ms；
# 单词叶子 anchor/mode/enabled/primary… 太通用，只认 R1–R4）。注释行/行尾注释里的名字不算读者。
sort -u "$W/readers_fe" "$W/fe_lit" > "$W/readers_all"
# R5 Rust 单文件共现：同一非测试 Rust 文件里既有顶层段名又有 `.叶子` 字段访问（单词叶子如 primary/fallback 的类型化读取）
: > "$W/rs_cooc"
if [ -s "$W/f_rs_readers" ]; then xargs python3 "$STRIP_PY" --separator < "$W/f_rs_readers" 2>/dev/null | awk -v keys="$W/sk_parts" -f "$W/ts_typed.awk" 2>/dev/null | sort -u > "$W/rs_cooc" || true; fi
sort -u "$W/readers_all" "$W/rs_cooc" > "$W/readers_all2"
cat "$W/rs_readers.txt" "$W/fe.txt" | grep -vE '^[[:space:]]*(//|/\*|\*)' | sed -E 's#[[:space:]]//.*$##' | grep -oE '[a-z][a-z0-9]*(_[a-z0-9]+)+' | sort -u > "$W/code_idents"
# 容器/动态节点（scenes.items.* 场景快照子集、*.items.*、additionalProperties.*）不是逐键读取的配置键，不参与零读者判定
grep -E '^[a-z_0-9]+\.[a-z_0-9]+' "$W/sk" | grep -vE '(^|\.)(items|additionalProperties)(\.|$)' | sort -u | comm -23 - "$W/readers_all2" | awk -F. 'NR==FNR{w[$0]=1;next} !($NF in w){print}' "$W/code_idents" - > "$W/v10"
r10=$(judge cfg-noreader "schema 配置键没有读者（完整路径/类型化字段读取均无；预留键/未接线）" "$W/v10")

[ ! -f "$W/failed" ] || fail=1
echo "INFO: 命令 代码 $(wc -l < "$W/code_cmds" | tr -d ' ') 条 ↔ spec 命令表 $(wc -l < "$W/spec_cmds" | tr -d ' ') 条（spec 侧豁免 ${r2##* } 条）"
echo "INFO: 事件 代码 $(wc -l < "$W/code_ev" | tr -d ' ') 条 ↔ spec 事件表 $(wc -l < "$W/spec_evs" | tr -d ' ') 条 ↔ 前端监听 $(wc -l < "$W/fe_ev" | tr -d ' ') 条（spec 侧豁免 ${r4##* }、没人听豁免 ${r5##* }）"
echo "INFO: 错误码 代码 $(wc -l < "$W/code_err" | tr -d ' ') 条 ↔ spec/errors.md $(wc -l < "$W/spec_err" | tr -d ' ') 条（豁免 ${r6##* }+${r7##* }）"
echo "INFO: 配置键 代码引用 $(wc -l < "$W/code_keys" | tr -d ' ') 条 ↔ schema 叶子键 $(wc -l < "$W/sk" | tr -d ' ') 条（设置页写入无读者豁免 ${r9##* }、零读者豁免 ${r10##* }、不在 schema 豁免 ${r8##* }）"
echo "INFO: 豁免清单共 $(grep -cvE '^[[:space:]]*(#|$)' scripts/contract-exemptions.txt) 条"
[ $fail -eq 0 ] && echo "check-contract-drift: OK" || { echo "check-contract-drift: FAILED"; exit 1; }
