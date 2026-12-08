#!/usr/bin/env bash
# 用法: bash scripts/e2e.sh [--level l1[,l2][,l3]|l4|all] [--scenario ID[,ID]] [--list] [--real-input] [--run-dir DIR] [--check-gate] [--help]
#
# 一条命令跑端到端测试（同传箱 e2e，架构与用法见 tests/e2e/README.md）。四个层（名字只用于显示，机器 id 就是 l1–l4）：
#   l1   度量与基础设施单测（纯 Python，无设备、无授权，<1 分钟）
#   l2   Rust 装配测试（cargo nextest，无设备替身；M3-a 与 R2 的无设备版本、度量口径对拍、既有发言链路/闭环测试）
#   l3   真实设备端到端（真实 e2e app + 真实 CoreAudio，BlackHole 2ch 录回）：缺授权/设备/构建时对应用例 SKIP 并列出缺项（SKIP = 未验证，不算通过）
#   l4   真实外联层（默认关闭）：必须设置 PTT_E2E_CLOUD=1；联网/可能计费/可能出声，agent 不执行；只能单独跑，不能与其它层组合。
#   all  （默认）l1 → l2 → l3（**永不自动加入 l4**）
#   --level     可只选一层，也可组合计算层（如 l1,l2，一次写出 gate 消费的同一份 report.json）；含 l4 的组合直接拒绝。
#   --scenario  只跑指定场景（M3-a、R2、C1…；--list 看全部）。l3/l4 用 pytest 标记筛选；l2 按 scenario 对应的测试二进制筛选。
#   --list      列出场景（层级、层名、位置、说明）后退出，不跑任何测试；接受与运行相同的 --level（如 l1,l2），也可配 --level l4 只看 L4，不需要 PTT_E2E_CLOUD。
#   --real-input  启用需要 CGEvent 真实键鼠的用例（需辅助功能授权；P1 暂无此类用例）。
#   --run-dir   指定产物目录（缺省 .cache/e2e/<时间戳>/；已存在的内容绝不删除）。
#   --check-gate  只检查发布门禁（同提交 L1+L2 通过 + 24 小时内 L3 通过），不跑测试；build-dmg.sh --pack recommended 会调用同一检查。
# 产物（.cache/e2e/<时间戳>/）：report.json（机器可读）+ report.md（人读：数值/阈值/判定/缺项/留证）+ 各层分报告；
#   失败自动留证：录回 wav、基线 wav、events.ndjson（H1 事件，含识别/翻译文本，仅本地）、app.stdout.txt、app.log 白名单计数。
#   `.cache` 其余内容绝不删除；本脚本不删除任何文件。
# 前置：先 bash scripts/e2e-setup.sh（建 venv、装依赖、构建并签名测试 app）；bash scripts/e2e-doctor.sh 看缺什么、你要点哪几项授权。
# 约定：L3 会通过 BlackHole 2ch 写入/录回并让被测 app 短暂运行；只向指定设备出声，不改系统默认输入输出与音量；不碰 /Applications 里的已装 app。
# 退出码：0 无失败（含全 SKIP，但报告里写明未验证）；1 有失败/出错；2 用法错误或缺前置（venv 未建）。
set -uo pipefail
. "$(dirname "$0")/lib/common.sh"
LEVEL=all; SCEN=""; LIST=0; REAL=0; RUN_DIR=""; GATE=0
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --level) shift; [ $# -gt 0 ] || usage_err "--level 需要参数"; LEVEL="$1" ;;
    --scenario) shift; [ $# -gt 0 ] || usage_err "--scenario 需要参数"; SCEN="$1" ;;
    --list) LIST=1 ;;
    --real-input) REAL=1 ;;
    --run-dir) shift; [ $# -gt 0 ] || usage_err "--run-dir 需要参数"; RUN_DIR="$1" ;;
    --check-gate) GATE=1 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
enter_root
SYS_PY="$(command -v python3 || true)"
[ -n "$SYS_PY" ] || need_user "找不到 python3。下一步：brew install python"
# 层选择只在 ptt_e2e/levels.py 解析一次：`l1,l2` 这类组合合法，未知层与含 L4 的组合在这里就以退出码 2 拒绝。
RUN_LEVELS="$(PYTHONPATH=tests/e2e "$SYS_PY" -m ptt_e2e.levels --run "$LEVEL")" || exit 2
# 下游只用规范化后的 RUN_LEVELS（空格、顺序、重复项都已收好），不再把原始 $LEVEL 拼进 argv；
# 只有 `all` 保留字面量，好让报告的 level 字段仍是 all 的语义。
SELECTED="$RUN_LEVELS"
case "$(printf '%s' "$LEVEL" | tr -d '[:space:]')" in all) SELECTED=all ;; esac
# e2e L4 默认关闭：真正跑 l4 必须显式 PTT_E2E_CLOUD=1；--list/--check-gate 只读，不执行用例，不拦。
if [ "$RUN_LEVELS" = l4 ] && [ "$LIST" = 0 ] && [ "$GATE" = 0 ] && [ "${PTT_E2E_CLOUD:-}" != 1 ]; then
  need_user "e2e L4 是真实外联层（联网、可能计费、可能出声），默认关闭。要运行请显式设置 PTT_E2E_CLOUD=1；只列场景可加 --list。"
fi

if [ "$LIST" = 1 ]; then PYTHONPATH=tests/e2e "$SYS_PY" -m ptt_e2e.catalog --level "$LEVEL"; exit $?; fi
if [ "$GATE" = 1 ]; then PYTHONPATH=tests/e2e exec "$SYS_PY" -m ptt_e2e.gate; fi

if [ -n "$SCEN" ]; then
  IDS=" $(PYTHONPATH=tests/e2e "$SYS_PY" -m ptt_e2e.catalog --ids) "
  for s in $(printf '%s' "$SCEN" | tr ',' ' '); do
    case "$IDS" in *" $s "*) ;; *) usage_err "未知场景：${s}（可选：${IDS}）" ;; esac
  done
fi

VENV_PY=".cache/e2e-venv/bin/python"
[ -x "$VENV_PY" ] || need_user "还没有 e2e 环境。下一步：bash scripts/e2e-setup.sh（建 venv、装依赖、构建测试 app；全程不需要你操作系统设置）"

[ -n "$RUN_DIR" ] || RUN_DIR=".cache/e2e/$(date +%Y%m%d-%H%M%S)"
mkdir -p "$RUN_DIR" || die "无法创建产物目录 $RUN_DIR"
RUN_ABS="$(cd "$RUN_DIR" && pwd)"
export PTT_E2E_RUN_DIR="$RUN_ABS"
say "e2e：层级=$LEVEL 场景=${SCEN:-全部} 产物=$RUN_DIR"
RC=0
JUNIT=""
RAN=""          # 实际跑过并应产出分报告的层（aggregate --expect 用，E-06）
# pytest 退出码 5 = 没有收集到任何用例。**不许吞**（E-06）：未筛选时必须算失败；
# 只有 `--scenario` 明确筛选后某层没有对应用例时，才记为“跳过”并说明。
layer_rc() {  # 层名 退出码 [允许0用例 0|1]
  local name="$1" r="$2" allow_empty="${3:-0}"
  if [ "$r" = 0 ]; then RAN="$RAN $name"
  elif [ "$r" = 5 ] && [ "$allow_empty" = 1 ]; then say "（$name 层没有匹配所选场景的用例，跳过）"
  else
    RC=1
    [ "$r" = 5 ] && warn "$name 层一个用例都没收集到（pytest 退出码 5）——什么都没测，不算通过"
    RAN="$RAN $name"
  fi
}

run_l1() {
  say "== L1 度量库/基础设施单测"
  PYTHONPATH=tests/e2e "$VENV_PY" -m pytest tests/e2e/l1 -q --rootdir=tests/e2e -c tests/e2e/pyproject.toml \
    --e2e-run-dir "$RUN_ABS" --e2e-level l1
  layer_rc l1 $?
}

run_l2() {
  say "== L2 装配测试（cargo nextest，无设备；默认跑全部 e2e_*.rs）"
  need_cmd cargo "安装 Rust 工具链（见 CONTRIBUTING.md「环境要求」）"
  local bins="" b args=""
  if [ -n "$SCEN" ]; then
    for s in $(printf '%s' "$SCEN" | tr ',' ' '); do
      b="$(PYTHONPATH=tests/e2e "$SYS_PY" -m ptt_e2e.catalog --l2-binary "$s")"
      [ -z "$b" ] || case " $bins " in *" $b "*) ;; *) bins="$bins $b" ;; esac
    done
    if [ -z "$bins" ]; then say "（所选场景没有 L2 对应测试，跳过 L2）"; return 0; fi
    for b in $bins; do args="$args --test $b"; done
  fi
  # 不带 --test 时 nextest 会跑 ptt-app 的全部测试目标（含 35 个 e2e_*.rs）——E-01：
  # 不再维护白名单，新增的 e2e_*.rs 自动纳入；有 --scenario 时才按场景映射的二进制筛选。
  # L2 用 default profile（不过滤，跑 ptt-app 全量），junit 由 .config/nextest.toml 的
  # `[profile.default.junit]` 输出——不再单独维护一个与 default 完全相同的 e2e profile。
  # nextest 的 junit 路径是**相对路径**（`path = "junit.xml"`），它落在 workspace 的
  # `target/nextest/default/` 下——实测 `CARGO_TARGET_DIR` 不参与这里的解析
  # （2026-11-07 在本 worktree 实测：设了 CARGO_TARGET_DIR 仍写到 `<repo>/target/nextest/default/junit.xml`）。
  # 两个位置都找，避免 target 目录在两者间切换时“跑过了却没有分报告”。
  local tgt="${CARGO_TARGET_DIR:-$PTT_ROOT/target}"
  local j1="$tgt/nextest/default/junit.xml" j2="$PTT_ROOT/target/nextest/default/junit.xml" rt
  rm -f "$j1" "$j2"   # 只删上一次的 junit，避免编译失败时误读旧结果
  if cargo nextest --version >/dev/null 2>&1; then
    # 显式 `--profile default`：环境里若有 NEXTEST_PROFILE=ci/realtime，L2 会跑成过滤过的集合、
    # junit 也会写到别的目录，这里必须钉死，不能靠“默认值恰好是 default”。
    # shellcheck disable=SC2086
    cargo nextest run -p ptt-app --profile default $args --no-fail-fast 2>&1 | tail -n 40
    rt=${PIPESTATUS[0]:-$?}
    JUNIT=""
    [ -f "$j1" ] && JUNIT="$j1"
    [ -f "$j2" ] && JUNIT="$j2"
    if [ -n "$JUNIT" ]; then cp "$JUNIT" "$RUN_ABS/l2-junit.xml"; JUNIT="$RUN_ABS/l2-junit.xml"
    else warn "没有生成 junit.xml（找过 ${j1} 与 ${j2}）；L2 结果以上面输出为准，报告里不会有 L2 用例"; RC=1; fi
    # 编译失败或有用例失败 → 失败（junit 只会记录实际执行过的用例，编译失败时可能为空）
    [ "$rt" = 0 ] || RC=1
    RAN="$RAN l2"
  else
    # shellcheck disable=SC2086
    cargo test -p ptt-app $args || RC=1
    RAN="$RAN l2"
  fi

  # MT-11 这类「Rust 与 TS 读同一份 fixture」的场景：L2 同时跑映射的 Vitest 规格。
  # 只跑 Rust 端会让 TS 侧漂移不被发现（映射见 tests/e2e/ptt_e2e/catalog.py 的 L2_VITEST）。
  local specs
  specs="$(PYTHONPATH=tests/e2e "$SYS_PY" -m ptt_e2e.catalog --l2-vitest "${SCEN:-all}")"
  if [ -n "$specs" ]; then
    say "== L2 TS 对拍（Vitest，与 Rust 共用同一份 fixture）"
    need_cmd pnpm "安装 Node 与 pnpm（见 CONTRIBUTING.md「环境要求」）"
    # shellcheck disable=SC2086
    pnpm -C apps/desktop exec vitest run $specs || RC=1
  fi
}

# E-02：跑 L3 前先核对被测 app 的构建戳，避免“改了源码却测旧 bundle、报告却写当前 sha”。
# 构建戳由 scripts/e2e-setup.sh 写成：`HEAD:apps/desktop HEAD:crates HEAD:spec HEAD:Cargo.lock` 四个 sha + 构建 profile。
check_built_stamp() {
  # 注意：`local a=… b="$a/…"` 在同一条命令里展开 `$a` 时 `a` 还没赋值（bash 3.2 + set -u 直接 unbound），必须分写。
  local dir app stamp
  dir="$PTT_ROOT/.cache/e2e-app"
  app="$dir/同传箱E2E.app"
  stamp="$dir/.built-stamp"
  [ -d "$app" ] || die "没有被测 app（${app}）。下一步：bash scripts/e2e-setup.sh"
  [ -f "$stamp" ] || die "没有被测 app 的构建戳（${stamp}）。下一步：bash scripts/e2e-setup.sh --rebuild"
  local built prof want
  built="$(cat "$stamp")"
  prof="$(printf '%s\n' $built | tail -n 1)"
  want="$(git rev-parse "HEAD:apps/desktop" "HEAD:crates" "HEAD:spec" "HEAD:Cargo.lock" 2>/dev/null | tr '\n' ' ')"
  [ -n "$want" ] || want="no-git "
  want="${want}${prof} "
  if [ "$built" != "$want" ]; then
    die "被测 app 是旧源码构建的（构建戳 ≠ 当前 HEAD：apps/desktop、crates、spec、Cargo.lock）。继续跑会测到旧 bundle。下一步：bash scripts/e2e-setup.sh（重建后再跑）"
  fi
  local dirty
  dirty="$(git status --porcelain -- apps crates spec Cargo.lock 2>/dev/null)"
  [ -z "$dirty" ] || warn "工作区有未提交的源码改动；构建戳只覆盖已提交代码，被测 app 可能不含这些改动"
  [ "$prof" = debug ] && warn "被测 app 是 debug 构建：时序不代表发布版；正式 L3 请用 bash scripts/e2e-setup.sh（默认 release）重建"
  return 0
}

run_l3() {
  say "== L3 真实 app + CoreAudio（缺条件的用例会 SKIP 并列缺项）"
  check_built_stamp
  local ra=""; [ "$REAL" = 1 ] && ra="--real-input"
  local sc="" allow=0; [ -n "$SCEN" ] && { sc="--e2e-scenario $SCEN"; allow=1; }
  # shellcheck disable=SC2086
  PYTHONPATH=tests/e2e "$VENV_PY" -m pytest tests/e2e/l3 -q --rootdir=tests/e2e -c tests/e2e/pyproject.toml \
    --e2e-run-dir "$RUN_ABS" --e2e-level l3 $ra $sc
  layer_rc l3 $? "$allow"
}

run_l4() {
  say "== L4 真实外联层（默认关闭；已由 PTT_E2E_CLOUD=1 显式授权）"
  # 骨架不需要被测 app；真实 C1/C2 用例由用例自身的预检/夹具检查 app 构建戳与 ADC，缺项 SKIP。
  local sc="" allow=0; [ -n "$SCEN" ] && { sc="--e2e-scenario $SCEN"; allow=1; }
  # shellcheck disable=SC2086
  PYTHONPATH=tests/e2e "$VENV_PY" -m pytest tests/e2e/l4 -q --rootdir=tests/e2e -c tests/e2e/pyproject.toml \
    --e2e-run-dir "$RUN_ABS" --e2e-level l4 $sc
  layer_rc l4 $? "$allow"
}

run_level() {
  case "$1" in
    l1) run_l1 ;;
    l2) run_l2 ;;
    l3) run_l3 ;;
    l4) run_l4 ;;
  esac
}

for lv in $(printf '%s' "$RUN_LEVELS" | tr ',' ' '); do
  # `--level all` 且给了 --scenario：L1 没有场景可筛，跑全部 L1 会与“只看这个场景”相悖，保持原行为只跑 L2/L3。
  if [ "$lv" = l1 ] && [ -n "$SCEN" ] && [ "$LEVEL" = all ]; then continue; fi
  # N-1138：L3 与别的层连着跑时，期间插拔音频设备/切换默认输出会被判环境错误；日常建议 L1/L2 与 L3 分开跑。
  if [ "$lv" = l3 ] && [ "$RUN_LEVELS" != l3 ]; then
    warn "注意：这次运行里 L3 跟在其它层后面连着跑。L3 期间不要插拔音频设备或切换默认输出，否则用例会被判为环境错误（见 tests/e2e/README.md）。"
  fi
  run_level "$lv"
done

# 聚合参数用数组逐项传：`--level "l1, l2"` 这类带空格的选择也必须是**一个**参数，
# 不能被 word-splitting 拆成 `l1,` 与 `l2`。
AGG=(--level "$SELECTED")
[ -n "$JUNIT" ] && AGG+=(--junit "$RUN_ABS/l2-junit.xml")
# E-06：声明跑过的层必须有分报告；哪层悄悄没产出，aggregate 直接报错，不能合并出“少了几层”的绿报告。
EXPECT="$(printf '%s' "$RAN" | tr ' ' ',' | sed 's/^,//; s/,$//')"
[ -z "$EXPECT" ] || AGG+=(--expect "$EXPECT")
PYTHONPATH=tests/e2e "$VENV_PY" -m ptt_e2e.aggregate "$RUN_ABS" "${AGG[@]}" || RC=1
[ "$RC" = 0 ] || warn "有失败/出错项：看 $RUN_DIR/report.md（失败留证在同目录下各子目录）"
exit "$RC"
