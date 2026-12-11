#!/usr/bin/env bash
# 生成/校验前端 IPC 绑定 apps/desktop/src/lib/bindings.ts（tauri-specta；前端不得手改）。
# 用法：scripts/gen-bindings.sh          重新生成并覆盖（先生成到临时文件，成功且非空才替换，失败不会损坏现有文件）
#       scripts/gen-bindings.sh --check  只校验：生成到临时文件并与现有文件比对，有漂移则失败
#       scripts/gen-bindings.sh --help
# 改了 apps/desktop/src-tauri/src/ipc.rs（命令/事件/DTO）后必须运行。cargo 运行限时默认 200 秒（无 timeout 时用 perl 回退）。
# 环境变量：GEN_BINDINGS_TIMEOUT=秒（默认 200；与 nextest 排队时用 580，调用方的 Bash timeout 也要 ≥ 它）；
#   GEN_BINDINGS_TARGET_DIR=绝对路径（独立 target 目录，不与 cargo nextest/clippy 争 target/ 文件锁，首次全量编译较慢）。
#   与 cargo nextest/test/clippy 共用 target/ 时会排队（cargo 的构建目录排他锁），单次可超 120 秒：先后串行跑，或用上面两个变量。
#   --check 命中自动 target 缓存（.cache/target-gen-bindings/<worktree 键>，同一 worktree 内跨 HEAD 复用，
#   不同 worktree 之间不共用：共用一份 target 会串别的分支的 artifact 编出 E0432；该目录留在各 worktree 自己）
#   且报漂移时，会自动用全新临时 target 复跑一次再判（P-80：旧 artifact 误报）；复跑仍需数分钟全量编译。
# 退出码：0 成功/无漂移；1 失败或有漂移；2 用法错误/缺 cargo。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
MODE=gen
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --check) MODE=check ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
# shellcheck disable=SC1091
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
need_cmd cargo "先运行 bash scripts/bootstrap.sh，或 source ~/.cargo/env"
# worktree 里没有 .cache（sherpa 静态库）时 cargo 的 build.rs 会 panic：先给出下一步
[ -e .cache/sherpa-libs ] || die "缺 .cache/sherpa-libs（sherpa-onnx 静态库）。下一步：主检出里 bash scripts/fetch-sherpa-libs.sh；在 worktree 里则 bash scripts/setup-worktree.sh 软链 .cache/sherpa-libs（收尾 bash scripts/setup-worktree.sh --unlink 解链）"
OUT=apps/desktop/src/lib/bindings.ts
make_tmp_file TMP
rc=0
TMO="${GEN_BINDINGS_TIMEOUT:-200}"
# 为什么会超过 120 秒（N-505，已查明）：本脚本与 cargo nextest/test/clippy/build 共用同一个 target/ 目录，cargo 在该目录上有“Blocking waiting for file lock”的排他锁，
# 谁先到谁编译，另一个排队；且 --features gen-bindings 让 ptt-app 以不同特性重新编译一遍，冷缓存时本身就要几十秒到数分钟。
# 解法：①别与 nextest/clippy 并行跑（先后串行，先跑本脚本再跑测试，或反之）；②必须并行时给本脚本独立 target 目录：GEN_BINDINGS_TARGET_DIR=/绝对路径（首次要全量编译，较慢，靠 sccache 缓解）；
# ③调用方显式给足超时：GEN_BINDINGS_TIMEOUT=580（秒，默认 200），Bash 工具的 timeout 也要 ≥ 此值。
if [ -n "${GEN_BINDINGS_TARGET_DIR:-}" ]; then
  export CARGO_TARGET_DIR="$GEN_BINDINGS_TARGET_DIR"
  say "使用独立 target 目录：${CARGO_TARGET_DIR}（首次需全量编译，不与其他 cargo 争锁）"
else
  # 用进程名精确匹配（pgrep -x cargo），避免把父 shell 的命令行（含 cargo/本脚本字样）误判成其他 cargo 进程
  busy="$(pgrep -x cargo 2>/dev/null | head -n 3 | while read -r pid; do ps -o args= -p "$pid" 2>/dev/null; done)" || true
  if [ -n "$busy" ]; then
    # 排队等锁会超过默认超时（P-76）：并发时直接换独立 target，而不是警告后干等。
    # 目录仍放 .cache 下，但按 worktree 隔离：.cache 只有只读子目录是主检出的软链，
    # target-gen-bindings 留在各 worktree 自己；若共用一份 target，别的分支的旧 artifact 会被当成
    # 可用（实测：拿到别的分支的 ptt_capability，编出 E0432）。键取当前检出根路径的校验和，路径不同
    # 就不共用；同一 worktree 内跨 HEAD 仍复用。要清缓存就删 .cache/target-gen-bindings/<键>。
    wt_key="$(printf '%s' "$PWD" | cksum | awk '{print $1}')"
    CARGO_TARGET_DIR="$PWD/.cache/target-gen-bindings/$wt_key"
    export CARGO_TARGET_DIR
    mkdir -p "$PWD/.cache"
    # 独立 target 首次要全量编译 ptt-app（gen-bindings 特性另编一遍），200 秒不够——只换目录不抬超时仍会误报失败（P-76 复发）。
    [ "$TMO" -lt 580 ] && TMO=580
    say "检测到其他 cargo 进程，自动改用独立 target 目录 ${CARGO_TARGET_DIR} 并把超时抬到 ${TMO} 秒（避免等锁与冷编译误报）；也可显式给 GEN_BINDINGS_TARGET_DIR"
  fi
fi
with_timeout "$TMO" cargo run -q -p ptt-app --features gen-bindings --bin gen-bindings -- "$TMP" || rc=$?
if [ "$rc" -ne 0 ]; then
  [ "$rc" -eq 124 ] && die "生成超时（${TMO} 秒）。多半是在排队等 target/ 锁或冷编译。下一步：等其他 cargo 结束后重跑；或 GEN_BINDINGS_TIMEOUT=580（并让调用方 timeout ≥ 该值）；或 GEN_BINDINGS_TARGET_DIR=<独立目录> 并行；也可先 cargo build -p ptt-app 预热"
  die "gen-bindings 运行失败（退出码 ${rc}），$OUT 未被改动。向上看 cargo 报错"
fi
[ -s "$TMP" ] || die "生成结果为空，$OUT 未被改动"
if [ "$MODE" = check ]; then
  [ -f "$OUT" ] || die "$OUT 不存在。下一步：bash scripts/gen-bindings.sh"
  if ! diff -u "$OUT" "$TMP"; then
    # P-80：自动 target 缓存（.cache/target-gen-bindings/<worktree 键>，同一 worktree 内跨 HEAD 复用）
    # 里的旧 artifact 会让 --check 与「新源码」比对出错判。命中该缓存时用全新临时 target 复跑一次，仍漂移才算真漂移。
    case "${CARGO_TARGET_DIR:-}" in
      *target-gen-bindings*)
        FRESH="$(mktemp -d "${TMPDIR:-/tmp}/gen-bindings-fresh.XXXXXX")"
        register_cleanup "$FRESH" "$(dirname "$FRESH")"
        TMP2="$(mktemp "${TMPDIR:-/tmp}/bindings-fresh.XXXXXX")"
        register_cleanup "$TMP2" "$(dirname "$TMP2")"
        say "检测到自动 target 缓存（P-80），用全新 target 复跑一次再判漂移（需全量编译，可能数分钟）…"
        rc2=0
        GEN_BINDINGS_TARGET_DIR="$FRESH" CARGO_TARGET_DIR="$FRESH" with_timeout "$TMO" \
          cargo run -q -p ptt-app --features gen-bindings --bin gen-bindings -- "$TMP2" || rc2=$?
        if [ "$rc2" -eq 0 ] && [ -s "$TMP2" ] && diff -u "$OUT" "$TMP2" >/dev/null; then
          safe_rm_rf "$FRESH" "$(dirname "$FRESH")" || true
          safe_rm_rf "$TMP2" "$(dirname "$TMP2")" || true
          say "全新 target 下无漂移：首次差异是旧缓存 artifact 误报（P-80）"
          echo "bindings.ts 无漂移"
          exit 0
        fi
        safe_rm_rf "$FRESH" "$(dirname "$FRESH")" || true
        safe_rm_rf "$TMP2" "$(dirname "$TMP2")" || true
        echo "全新 target 下仍不一致：确认是真漂移" >&2
        ;;
    esac
    echo "bindings.ts 与 Rust 不一致：请运行 scripts/gen-bindings.sh 并提交结果" >&2; exit 1
  fi
  echo "bindings.ts 无漂移"
else
  cp "$TMP" "$OUT.new.$$" && mv -f "$OUT.new.$$" "$OUT" || { rm -f "$OUT.new.$$"; die "写入 $OUT 失败"; }
  echo "已生成 $OUT"
fi
