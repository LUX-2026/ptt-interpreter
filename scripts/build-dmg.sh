#!/usr/bin/env bash
# 用法: bash scripts/build-dmg.sh [--pack minimal|recommended|both] [--arch universal|aarch64|x86_64] [--adhoc] [--install] [--e2e-ci-evidence <dir>] [--allow-real-device-missing] [--allow-e2e-unverified] [--dry-run] [--stage-only] [--selftest] [--help]
#
# 本机构建 → 固定自签证书签名 → 打 dmg（个人自用；不做公证、不做分发）。
#   一次构建产出两个 DMG（默认 --pack both，串行构建）：
#     dist/minimal/TongChuanXiang-<ver>-minimal-<arch>.dmg
#     dist/recommended/TongChuanXiang-<ver>-recommended-<arch>.dmg
#   每包独立输出目录（dist/<pack>/）与暂存目录（.cache/bundle-staging/<pack>/），构建前清空，禁止互相污染。
#   --pack minimal      最小包：不含模型，也没有 model-pack.json / bundle-manifest.json。
#   --pack recommended  推荐包：按清单 profiles.recommended（经 scripts/lib/model-plan.sh）暂存模型的解压后形态到
#                       Contents/Resources/models，并写 Contents/Resources/model-pack.json 与 bundle-manifest.json。
#                       构建前跑 scripts/verify-models.sh --profile recommended；成员 status 非 verified 拒绝打包。
#   --pack both         一次构建两包（默认）；两包串行，各自输出目录。
#   --full / --lite     旧旗标兼容别名：--full = --pack recommended，--lite = --pack minimal。
#   推荐包暂存规则：归档已有解压目录就用，否则用系统 tar 解压；排除 *.tar.bz2、sha256.txt、清单外文件、BlackHole pkg。
#               目录型模型可用清单字段 bundle_files（相对路径白名单）指定随包文件集；bundle_overrides 在暂存时用
#               清单指定的版本替换同名文件（下载并校验 sha256，缓存复用）。--dry-run 只报体积、不下载。
#   推荐包构建前先跑 scripts/verify-models.sh --profile recommended，未通过即失败（缺模型 → 先 bash scripts/fetch-models.sh）。
#               资源经 tauri build --config 的临时 JSON（bundle.resources）叠加，不改 tauri.conf.json；最小包不受影响。
#               PTT_MODELS_MANIFEST / PTT_MODELS_DIR / PTT_BUNDLE_STAGING / PTT_DIST_DIR 可覆盖清单、模型源目录、暂存根、输出根（仅供测试）。
#               包内 .so/.dylib/Mach-O 由下面“签名”步骤逐个签。
#   --allow-needs-review  （仅推荐包，个人自用不分发构建）放行清单里 status=needs_review 的随包模型；缺省仍拒绝。
#               只放行 needs_review：needs_fetch 等其它非 verified 仍拒绝。放行时醒目列出条目，提示“仅限个人自用，不得对外分发”。
#   --allow-yellow  （仅推荐包）放行 scripts/packaging-readiness.sh 里除红项外的全部黄项；缺省黄项拒绝
#               （needs_review 黄项另有上面的专用开关；optional_download 与 --adhoc 的 adhoc_signing 默认放行）。
#   --stage-only 只做暂存（推荐包含模型校验、model-pack.json、bundle-manifest.json）然后退出：不构建、不签名。
#               须包含推荐包（--pack recommended 或 both）。用于复查裁剪结果与暂存清单。
#   --arch      目标架构，默认 universal（universal-apple-darwin；一次不成功时见 docs/pitfalls.md 第 9 条）。
#   --adhoc     没有固定证书时允许回落 ad-hoc 签名（每次构建授权都会失效；默认没有证书就失败，避免悄悄丢授权）。
#   --install   构建后把 .app 覆盖安装到 /Applications（app 正在运行时拒绝）。只允许单包构建；不带此参数只打印安装提示。
#   --e2e-ci-evidence <dir>  （仅推荐包）用同一提交的 CI 证据重算 L1/L2：<dir> 下须有 l1/report-l1.json、
#               ci/junit.xml、realtime/junit.xml（ci.yml 三个 artifact 的下载结果）。重算结果写进 .cache/e2e-ci/
#               （每次先清空），不读 .cache/e2e/ 的旧报告——构建机上的历史证据不能顶替本次提交。
#   --allow-real-device-missing （仅推荐包）真机层（L3）没有证据时默认失败，加此开关才放行，并醒目警告
#               “真机层未验证”。无论 L1/L2 来自本地报告、CI 证据还是被跳过，这一层都单独检查。
#   --allow-e2e-unverified （仅推荐包）跳过计算证据（L1/L2）门禁的唯一开关：非默认，跳过时醒目警告。
#               与 --e2e-ci-evidence 互斥。本地跑过 bash scripts/e2e.sh 时会自动读到同提交报告，通常不需要它。
#               门禁引导期（从未有过真实 L3 记录）只警告不阻断；之后自动强制。最小包不检查。所有构建结束后都会断言发布 .app 不含 e2e 钩子。
#   --dry-run   只打印将执行的步骤，不构建、不签名、不写 dist/、不安装。
#   --selftest  离线自检：命名、推荐包暂存（含 tar 解压）、model-pack.json、bundle-manifest.json 双向校验、
#               最小包否定断言、*.pkg 否定、资源叠加；不构建、不联网、不写 dist/。
#   许可文本：assets/licenses/ 先复制到每包自己的 staging，并在 staging 生成 third-party-notices.html，
#              再整目录随包进 Contents/Resources/licenses/（两包都带）。同样经 tauri build --config 的临时 JSON
#              （bundle.resources）叠加；构建后核对每份许可正文与 notices 存在且非空。
# 产物：dist/<pack>/TongChuanXiang-<ver>-<pack>-<arch>.dmg 与同名 .sha256（dist/ 已被 git 忽略）。
#   每个 DMG 根目录：<App>.app、指向 /Applications 的快捷方式、《首次打开.txt》（源 assets/首次打开.txt）。
#   版本取 PTT_RELEASE_VERSION，否则 apps/desktop/src-tauri/tauri.conf.json 的 version。
# 规则（任务卡与 spec/packaging.md）：
#   - 固定证书：名称 TongChuanXiang Local Sign，签名时用它的 SHA-1（.secrets/signing/cert-sha1.txt 或环境变量
#     PTT_SIGN_SHA1）指定，避免同名证书歧义；两者都没有时回落到“钥匙串里唯一的同名证书”并把 SHA-1 记进 cert-sha1.txt；
#     证书由 scripts/make-signing-cert.sh 一次性创建。
#   - bundle id 永不改：构建前核对 tauri.conf.json 的 identifier 必须是 com.local.tongchuanxiang。
#   - Info.plist 必含 NSMicrophoneUsageDescription、NSAudioCaptureUsageDescription、NSLocalNetworkUsageDescription（构建后用 plutil 复核）。
#   - BlackHole 官方 pkg 不随 dmg：上游编译产物 All rights reserved，不得再分发。本脚本只做三态检测/引导，
#     绝不把 pkg 拷进产物，也不自动安装驱动（由首启向导引导到官方下载页）。产物与 DMG staging 内断言无 *.pkg。
#   - 许可：assets/licenses/ 先复制到 staging，并在 staging 生成 third-party-notices.html（gen-licenses.sh --notices），
#     再整体作为 bundle.resources 打进 Contents/Resources/licenses/；产物内断言每份正文与 notices 非空。
#   - 推荐包完整性：bundle-manifest.json 记录模型载荷每个文件的相对路径/字节/sha256；构建后按它双向校验
#     （清单不多不少、字节与哈希一致），再按计划成员名逐一确认 Resources/models/<name> 存在。
#   - 签名由内到外逐个，不用 --deep；校验用 codesign --verify --deep --strict。
# 失败时按提示的“下一步”处理：缺证书 → make-signing-cert.sh --apply；缺 rust target → rustup target add（需联网）；
#   缺前端依赖 → pnpm -C apps/desktop install。环境变量 SHERPA_ONNX_ARCHIVE_DIR 会原样传给 cargo（离线缓存）。
# 安全：所有删除都带路径前缀护栏（只会删 dist/<pack>/、暂存根、CARGO_TARGET_DIR 下的 app bundle）；
#   dmg 先写到包目录下的临时文件，成功后才改名；临时 stage 目录在退出（含失败/Ctrl-C）时自动清理；
#   --install 先复制到 /Applications 里的临时目录，再用 atomic_replace_dir 替换旧 app。
# 退出码：0 成功（含 --dry-run/--selftest）；1 失败；2 用法错误。产物目录读取 CARGO_TARGET_DIR（未设则 $ROOT/target；相对路径按仓库根解析）。
#   推荐包另有清单状态门禁：随包模型 status 非 verified 即拒绝打包（B136）。
# 兼容 macOS 自带 bash 3.2。
set -euo pipefail
# shellcheck source=lib/signing-common.sh
. "$(dirname "$0")/lib/signing-common.sh"
# shellcheck source=lib/model-plan.sh
. "$(dirname "$0")/lib/model-plan.sh"

ARCH="universal"
PROFILE="recommended"   # 推荐包随包成员：profiles.recommended（spec §9.1）
ADHOC=0
INSTALL=0
DRY_RUN=0
PACK_MODE="both"        # minimal|recommended|both（默认一次构建两包）
PACK_SET=0
STAGE_ONLY=0
SELFTEST=0
ALLOW_NR=0
ALLOW_YELLOW=0
ALLOW_E2E_UNVERIFIED=0
ALLOW_REAL_DEVICE_MISSING=0
E2E_CI_EVIDENCE=""
set_pack_mode() { # <minimal|recommended|both> <旗标名>
  if [ "$PACK_SET" = "1" ] && [ "$PACK_MODE" != "$1" ]; then
    usage_err "--pack / --full / --lite 只能指定一种包（当前 ${PACK_MODE}，又给了 $2）"
  fi
  PACK_MODE="$1"; PACK_SET=1
}
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --allow-needs-review) ALLOW_NR=1 ;;
    --allow-yellow) ALLOW_YELLOW=1 ;;
    --allow-e2e-unverified) ALLOW_E2E_UNVERIFIED=1 ;;
    --allow-real-device-missing) ALLOW_REAL_DEVICE_MISSING=1 ;;
    --e2e-ci-evidence) shift; [ $# -gt 0 ] || usage_err "--e2e-ci-evidence 需要参数（下载好的 CI 证据目录）"; E2E_CI_EVIDENCE="$1" ;;
    --e2e-ci-evidence=*) E2E_CI_EVIDENCE="${1#--e2e-ci-evidence=}" ;;
    --arch) shift; [ $# -gt 0 ] || usage_err "--arch 需要参数"; ARCH="$1" ;;
    --adhoc) ADHOC=1 ;;
    --install) INSTALL=1 ;;
    --dry-run) DRY_RUN=1 ;;
    --stage-only) STAGE_ONLY=1 ;;
    --selftest) SELFTEST=1 ;;
    --pack) shift; [ $# -gt 0 ] || usage_err "--pack 需要参数（minimal|recommended|both）"; set_pack_mode "$1" "--pack" ;;
    --pack=*) set_pack_mode "${1#--pack=}" "--pack" ;;
    --full) set_pack_mode recommended "--full" ;;
    --lite) set_pack_mode minimal "--lite" ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
case "$PACK_MODE" in
  minimal|recommended|both) ;;
  *) usage_err "--pack 只能是 minimal、recommended、both（收到 ${PACK_MODE}）" ;;
esac
PACKS=()
case "$PACK_MODE" in
  both) PACKS=(minimal recommended) ;;
  *) PACKS=("$PACK_MODE") ;;
esac
pack_included() { case " ${PACKS[*]} " in *" $1 "*) return 0 ;; esac; return 1; }

case "$ARCH" in
  universal) TRIPLE="universal-apple-darwin" ;;
  aarch64) TRIPLE="aarch64-apple-darwin" ;;
  x86_64) TRIPLE="x86_64-apple-darwin" ;;
  *) usage_err "--arch 只能是 universal、aarch64、x86_64。" ;;
esac
if [ "$STAGE_ONLY" = "1" ] && ! pack_included recommended; then
  usage_err "--stage-only 须包含推荐包（--pack recommended 或 both）"
fi
if { [ "$ALLOW_NR" = "1" ] || [ "$ALLOW_YELLOW" = "1" ] || [ "$ALLOW_E2E_UNVERIFIED" = "1" ] \
     || [ "$ALLOW_REAL_DEVICE_MISSING" = "1" ] || [ -n "$E2E_CI_EVIDENCE" ]; } && ! pack_included recommended; then
  usage_err "--allow-needs-review / --allow-yellow / --allow-e2e-unverified / --allow-real-device-missing / --e2e-ci-evidence 须包含推荐包（--pack recommended 或 both）"
fi
if [ "$ALLOW_E2E_UNVERIFIED" = "1" ] && [ -n "$E2E_CI_EVIDENCE" ]; then
  usage_err "--allow-e2e-unverified 与 --e2e-ci-evidence 互斥：要么用 CI 证据重算，要么显式声明不做计算证据检查"
fi
if [ "$INSTALL" = "1" ] && [ "$PACK_MODE" = "both" ]; then
  usage_err "--install 只能用于单包构建；两包请分别 --pack minimal / --pack recommended"
fi

TAURI_DIR="$ROOT/apps/desktop/src-tauri"
DIST="${PTT_DIST_DIR:-$ROOT/dist}"
ENTITLEMENTS="$TAURI_DIR/Entitlements.plist"
MODELS_SRC="${PTT_MODELS_DIR:-$ROOT/.cache/models}"            # 推荐包随包的模型目录（原样）
MODELS_MANIFEST="${PTT_MODELS_MANIFEST:-$ROOT/spec/models-manifest.json}"
MODEL_PLAN_MANIFEST="$MODELS_MANIFEST"   # 计划展开与状态门禁读同一份清单
export MODEL_PLAN_MANIFEST
MODELS_RES_DIR="models"                                        # 包内 Contents/Resources/models/
PACK_MARKER_NAME="model-pack.json"                             # 包内 Contents/Resources/model-pack.json
BUNDLE_MANIFEST_NAME="bundle-manifest.json"                    # 包内 Contents/Resources/bundle-manifest.json
RES_ROOT_REL="Contents/Resources"                              # bundle-manifest 的根（files[].path 相对它）
STAGE_ROOT="${PTT_BUNDLE_STAGING:-$ROOT/.cache/bundle-staging}" # 各包暂存根（.cache/ 被 git 忽略）
MODELS_FILES=0
LICENSES_SRC="$ROOT/assets/licenses"                           # 仓库内许可正文源
FIRST_OPEN_SRC="$ROOT/assets/首次打开.txt"                      # DMG 根目录说明文件的唯一源（REL-2）
LICENSES_RES_DIR="licenses"                                    # 包内 Contents/Resources/licenses/
LICENSE_FILES="Apache-2.0.txt Silero-MIT.txt FunASR-Model-License-1.1.txt VCTK-CC-BY-4.0.txt MeloTTS-MIT.txt README.md"
NOTICES_FILE="third-party-notices.html"
# 版本：PTT_RELEASE_VERSION 优先，否则 tauri.conf.json 的 version（产物名用）
VERSION="${PTT_RELEASE_VERSION:-$(jq -r '.version // empty' "$TAURI_DIR/tauri.conf.json" 2>/dev/null || true)}"
[ -n "$VERSION" ] || die "无法确定版本号。下一步：设 PTT_RELEASE_VERSION=<版本>，或检查 $TAURI_DIR/tauri.conf.json 的 version。"
case "$VERSION" in
  *[!0-9A-Za-z._-]*) die "版本号含非法字符（只允许字母数字 . _ -）：${VERSION}" ;;
esac

# 预检失败：真实执行时终止；空跑时只提示并继续，让计划能完整打印。
PRE_FAIL=0
pre_fail() { if [ "$DRY_RUN" = "1" ]; then warn "（空跑）$*"; PRE_FAIL=1; else die "$*"; fi; }

# ---- 推荐包暂存（--pack recommended）：成员 = 清单 profiles.recommended 的槽值（不含 driver）的解压后形态
# 计划行 "copy|extract<TAB>包内名<TAB>源路径<TAB>白名单<TAB>替换JSON<TAB>id"：
#   白名单 = 清单 bundle_files（逗号分隔，空=整个目录/归档）；替换JSON = 清单 bundle_overrides（空={}）。
# copy 源可以是文件或已有解压目录；extract 只有压缩包时解压。
# 成员选择只走 scripts/lib/model-plan.sh（jq 字面量展开），不在这里按 core/purpose 过滤。
# 包内名 = 清单下载地址的文件名（归档去掉 .tar.bz2，即解压后的顶层目录名；解压后会核对）。
stage_plan() {
  local rows url id files overrides src top ids_json
  ids_json="$(model_plan_members_json "$PROFILE")" \
    || { echo "清单 $MODELS_MANIFEST 的计划 $PROFILE 解析失败" >&2; return 1; }
  rows="$(jq -r --argjson ids "$ids_json" '.models[] | select(.id as $id | $ids | index($id)) | [(.urls.modelscope // .urls.official // .urls.github // .urls.huggingface // ""), (.id // ""), ((.bundle_files // []) | if length == 0 then "-" else join(",") end), ((.bundle_overrides // {}) | if length == 0 then "-" else tojson end)] | @tsv' "$MODELS_MANIFEST")" \
    || { echo "清单 $MODELS_MANIFEST 解析失败" >&2; return 1; }
  while IFS="$(printf '\t')" read -r url id files overrides; do
    [ -n "$url" ] || { echo "清单有模型条目没有下载地址，无法确定包内名" >&2; return 1; }
    # 空字段会合并连续 tab，files 保留 "-" 占位，消费方再还原为空。
    [ "$overrides" = "-" ] && overrides="{}"
    src="${url##*/}"
    case "$src" in
      *.tar.bz2)
        top="${src%.tar.bz2}"
        [ -f "$MODELS_SRC/$src" ] || [ -d "$MODELS_SRC/$top" ] || { echo "缺少模型 ${src}（${MODELS_SRC}）" >&2; return 1; }
        if [ -d "$MODELS_SRC/$top" ]; then
          printf 'copy\t%s\t%s\t%s\t%s\t%s\n' "$top" "$MODELS_SRC/$top" "$files" "$overrides" "$id"
        else
          printf 'extract\t%s\t%s\t%s\t%s\t%s\n' "$top" "$MODELS_SRC/$src" "$files" "$overrides" "$id"
        fi ;;
      *)
        [ -e "$MODELS_SRC/$src" ] || { echo "缺少模型 ${src}（${MODELS_SRC}）" >&2; return 1; }
        printf 'copy\t%s\t%s\t%s\t%s\t%s\n' "$src" "$MODELS_SRC/$src" "$files" "$overrides" "$id" ;;
    esac
  done <<EOF
$rows
EOF
}

# 一个文件的字节数（读不到按 0）。
file_bytes() { stat -f %z "$1" 2>/dev/null || echo 0; }

# 归档内某相对路径的字节数（去掉顶层目录）。
archive_file_bytes() {
  tar -tvjf "$1" | awk -v want="$2" '$1 ~ /^-/ { n=$NF; sub(/^[^\/]*\//,"",n); if (n==want) { print $5; exit } }'
}

# 白名单（逗号分隔）里的文件数。
bundle_count() { printf '%s' "$1" | awk -F, '{print NF}'; }

# 白名单相对整个目录剔除的文件："<n> 个，约 <MB>"（无剔除时输出空）。
bundle_excluded() {
  local src="$1" files="$2" n=0 b=0 rel
  [ -d "$src" ] && [ -n "$files" ] || return 0
  while IFS= read -r rel; do
    case ",$files," in *",$rel,"*) ;; *) n=$((n+1)); b=$((b+$(file_bytes "$src/$rel")));; esac
  done <<EOF
$(cd "$src" && find . -type f | sed 's|^\./||')
EOF
  [ "$n" -gt 0 ] && printf '%s 个，约 %s' "$n" "$(human_mb "$b")"
  return 0
}

# 一条计划的文件数与字节（估算，不写盘）："<文件数> <字节>"；bundle_overrides 用替换文件大小抵掉原文件。
stage_size_of() {
  local kind="$1" src="$2" files="$3" overrides="$4" n=0 b=0 f key osz nsz
  [ "$files" = "-" ] && files=""
  if [ "$kind" = "copy" ]; then
    if [ -d "$src" ]; then
      if [ -n "$files" ]; then
        local OLDIFS="$IFS"; IFS=','
        for f in $files; do
          if [ -f "$src/$f" ]; then n=$((n+1)); b=$((b+$(file_bytes "$src/$f"))); fi
        done
        IFS="$OLDIFS"
      else
        n="$(find "$src" -type f | wc -l | tr -d ' ')"
        b="$(du -sk "$src" | awk '{print $1*1024}')"
      fi
    else
      n=1; b="$(file_bytes "$src")"
    fi
  elif [ -n "$files" ]; then
    read -r n b <<<"$(tar -tvjf "$src" | awk -v list="$files" 'BEGIN{nn=split(list,a,",");for(i=1;i<=nn;i++)want[a[i]]=1;c=0;s=0} $1 ~ /^-/ {p=$NF; sub(/^[^\/]*\//,"",p); if (p in want) {c++; s+=$5}} END {printf "%d %d\n", c+0, s+0}')"
  else
    read -r n b <<<"$(tar -tvjf "$src" | awk '$1 ~ /^-/ {c++; s+=$5} END {printf "%d %d\n", c+0, s+0}')"
  fi
  if [ -n "$overrides" ] && [ "$overrides" != "{}" ]; then
    while IFS="$(printf '\t')" read -r key nsz; do
      [ -n "$key" ] || continue
      if [ "$kind" = "copy" ]; then osz="$(file_bytes "$src/$key")"; else osz="$(archive_file_bytes "$src" "$key")"; fi
      b=$((b - ${osz:-0} + ${nsz:-0}))
    done <<EOF
$(printf '%s' "$overrides" | jq -r 'to_entries[] | [.key, ((.value.size_bytes // 0) | tostring)] | @tsv')
EOF
  fi
  printf '%s %s\n' "$n" "$b"
}

# 字节 → 人读（M，保留一位小数的粗略）
human_mb() { awk -v b="$1" 'BEGIN{printf "%.0fM", b/1048576}'; }

# 只复制白名单列出的文件（保留子目录）。
copy_selected() {
  local src="$1" dest="$2" files="$3" f OLDIFS="$IFS"
  mkdir -p "$dest"
  IFS=','
  for f in $files; do
    case "$f" in ""|/*|*..*) die "清单 bundle_files 含非法路径：$f";; esac
    [ -f "$src/$f" ] || die "清单 bundle_files 指定的文件不存在：${src}/${f}（清单与归档不一致）。下一步：核对 spec/models-manifest.json 的 tts_vctk.bundle_files。"
    mkdir -p "$dest/$(dirname "$f")"
    cp -p "$src/$f" "$dest/$f" || die "复制 $f 失败（磁盘空间？）。"
  done
  IFS="$OLDIFS"
}

# 解压后按白名单删掉多余文件（只在暂存目录内，不碰 .cache）。
prune_to_files() {
  local dest="$1" files="$2" rel
  while IFS= read -r rel; do
    case ",$files," in *",$rel,"*) ;; *) rm -f "$dest/$rel";; esac
  done <<EOF
$(cd "$dest" && find . -type f | sed 's|^\./||')
EOF
  find "$dest" -type d -empty -delete 2>/dev/null || true
}

# 应用清单 bundle_overrides：用指定版本替换暂存目录里的同名文件（下载后校验 sha256，缓存复用）。
apply_overrides() {
  local dest="$1" overrides="$2" id="$3" key url sha want cache tmp got
  [ -n "$overrides" ] && [ "$overrides" != "{}" ] || return 0
  [ -d "$dest" ] || return 0
  while IFS="$(printf '\t')" read -r key url sha want; do
    [ -n "$key" ] || continue
    case "$key" in ""|/*|*..*) die "清单 bundle_overrides 含非法路径：$key";; esac
    cache="$OVERRIDE_CACHE/$id-$(printf '%s' "$key" | tr '/' '_')"
    if [ -f "$cache" ] && [ "$(shasum -a 256 "$cache" | awk '{print $1}')" = "$sha" ]; then
      say "  替换 ${id}/${key}（缓存命中，$(human_mb "$(file_bytes "$cache")")）"
    else
      [ -n "$url" ] || die "清单 bundle_overrides.$key 没有可用下载地址。"
      command -v curl >/dev/null 2>&1 || die "缺少 curl，无法获取清单 bundle_overrides.${key}。"
      say "  替换 ${id}/${key}：从 $(printf '%s' "$url" | sed 's|https://||; s|/.*||') 取清单指定版本（$(human_mb "$want")）"
      mkdir -p "$OVERRIDE_CACHE"
      tmp="$cache.part.$$"
      if ! curl -fsSL --max-time 300 "$url" -o "$tmp"; then
        rm -f "$tmp"
        die "下载替换文件 $key 失败（需联网一次）。下一步：联网重试，或预先把已校验文件放到 ${OVERRIDE_CACHE}/${id}-${key}。"
      fi
      got="$(shasum -a 256 "$tmp" | awk '{print $1}')"
      if [ "$got" != "$sha" ]; then rm -f "$tmp"; die "替换文件 ${key} sha256 不符（期望 ${sha}，实际 ${got}），拒绝打包。"; fi
      mv -f "$tmp" "$cache" || die "缓存替换文件 $key 失败。"
    fi
    mkdir -p "$dest/$(dirname "$key")"
    cp -p "$cache" "$dest/$key" || die "写入替换文件 $key 失败。"
  done <<EOF
$(printf '%s' "$overrides" | jq -r 'to_entries[] | [.key, ([.value.urls.hf_mirror, .value.urls.huggingface, .value.urls.mirror] | map(select(. != null)) | .[0] // ""), (.value.sha256 // ""), ((.value.size_bytes // 0) | tostring)] | @tsv')
EOF
}

# 真实暂存：先清空 ${MODELS_STAGE}（护栏：只在 $STAGE_ROOT 之内），再按计划复制/解压；保留结果供复查
# 可选传入已计算的计划（避免重复 stage_plan）。
stage_models_real() {
  local plan="${1:-}" kind name src files overrides id
  if [ -z "$plan" ]; then
    plan="$(stage_plan)" || die "无法暂存推荐包的模型（见上方原因）。下一步：bash scripts/fetch-models.sh，或改用 --pack minimal。"
  fi
  safe_rm_rf "$MODELS_STAGE" "$STAGE_ROOT" || die "拒绝清理暂存目录 $MODELS_STAGE"
  mkdir -p "$MODELS_STAGE"
  while IFS="$(printf '\t')" read -r kind name src files overrides id; do
    [ -n "$name" ] || continue
    [ "$files" = "-" ] && files=""
    if [ "$kind" = "copy" ]; then
      if [ -d "$src" ] && [ -n "$files" ]; then
        copy_selected "$src" "$MODELS_STAGE/$name" "$files"
      else
        cp -R "$src" "$MODELS_STAGE/" || die "复制 $name 失败（磁盘空间？）。"
      fi
    else
      tar -xjf "$src" -C "$MODELS_STAGE" || die "解压 $(basename "$src") 失败（压缩包损坏？）。下一步：bash scripts/verify-models.sh 核对。"
      [ -e "$MODELS_STAGE/$name" ] || die "解压 $(basename "$src") 后没有顶层目录 ${name}（清单名与归档不一致）。"
      [ -n "$files" ] && prune_to_files "$MODELS_STAGE/$name" "$files"
    fi
    apply_overrides "$MODELS_STAGE/$name" "$overrides" "$id"
    say "  暂存 $name"
  done <<EOF
$plan
EOF
  MODELS_FILES="$(find "$MODELS_STAGE" -type f | wc -l | tr -d ' ')"
  [ "$MODELS_FILES" -gt 0 ] || die "暂存结果为空（${MODELS_STAGE}）。"
  say "暂存完成：$MODELS_FILES 个文件，$(du -sh "$MODELS_STAGE" | cut -f1)（${MODELS_STAGE}；保留供复查，下次覆盖）"
}

# 许可 staging：复制 assets/licenses/ 的正文，并在同一目录生成 notices（不联网、不手写正文）。
stage_licenses_real() {
  local f
  safe_rm_rf "$LICENSES_STAGE" "$STAGE_ROOT" || die "拒绝清理许可 staging $LICENSES_STAGE"
  mkdir -p "$LICENSES_STAGE" || die "无法创建许可 staging $LICENSES_STAGE"
  for f in "$LICENSES_SRC"/*; do
    [ -f "$f" ] || continue
    case "$(basename "$f")" in .*) continue ;; esac
    cp -p "$f" "$LICENSES_STAGE/$(basename "$f")" || die "复制许可正文 $(basename "$f") 到 staging 失败。"
  done
  bash "$ROOT/scripts/gen-licenses.sh" --notices --output "$LICENSES_STAGE/$NOTICES_FILE" \
    || die "生成 third-party-notices.html 失败（见上方原因）。下一步：确认 cargo-about 已安装、bash scripts/gen-licenses.sh --selftest 通过。"
  [ -s "$LICENSES_STAGE/$NOTICES_FILE" ] || die "生成的 third-party-notices.html 为空。"
  grep -q '第三方许可与署名' "$LICENSES_STAGE/$NOTICES_FILE" \
    || die "third-party-notices.html 缺少标题「第三方许可与署名」，生成内容不完整。"
  say "许可 staging：$(find "$LICENSES_STAGE" -type f | wc -l | tr -d ' ') 个文件（含 ${NOTICES_FILE}，${LICENSES_STAGE}）"
}

# ====================== 双产物：路径、标记、暂存清单与产物自校验 ======================

# 产物文件名（release/#23 复用）：<version> <pack> <arch>
pack_artifact_basename() {
  printf 'TongChuanXiang-%s-%s-%s.dmg\n' "$1" "$2" "$3"
}

# 每包独立的输出目录、暂存目录与文件路径（构建前调用；构建前清空由 build_one_pack 负责）。
setup_pack_paths() { # <minimal|recommended>
  PACK="$1"
  PROFILE="$1"
  PACK_DIST="$DIST/$PACK"
  STAGE="$PACK_DIST/stage"
  PACK_DMG="$PACK_DIST/$(pack_artifact_basename "$VERSION" "$PACK" "$ARCH")"
  PACK_CACHE="$STAGE_ROOT/$PACK"
  MODELS_STAGE="$PACK_CACHE/$MODELS_RES_DIR"
  LICENSES_STAGE="$PACK_CACHE/licenses"
  OVERRIDE_CACHE="${PTT_BUNDLE_OVERRIDE_CACHE:-$PACK_CACHE/.override-cache}"
  MARKER_STAGE="$PACK_CACHE/$PACK_MARKER_NAME"
  MANIFEST_STAGE="$PACK_CACHE/$BUNDLE_MANIFEST_NAME"
}

# 推荐包包标记：{ "pack":"recommended", "schema_version":2 }（运行期只读它判定包型）。
write_pack_marker() { # <输出文件>
  printf '{"pack":"recommended","schema_version":2}\n' > "$1"
}

# 模型载荷文件（相对 Contents/Resources）：model-pack.json + models/**。
# 许可与 bundle-manifest.json 本身不属于模型载荷；推荐包与最小包都用同一判据。
pack_payload_paths() { # <resources_root>
  local root="$1"
  ( cd "$root" && {
      [ -f "$PACK_MARKER_NAME" ] && printf '%s\n' "$PACK_MARKER_NAME"
      [ -d "$MODELS_RES_DIR" ] && find "$MODELS_RES_DIR" -type f
    } | LC_ALL=C sort )
}

# 写暂存清单：每个模型载荷文件的相对路径（相对 Contents/Resources）、字节、sha256。
write_bundle_manifest() { # <resources_root> <输出文件> <pack>
  local root="$1" out="$2" pack="$3" tmp rel bytes sha
  tmp="$out.tmp.$$"
  : > "$tmp"
  while IFS= read -r rel; do
    [ -n "$rel" ] || continue
    bytes="$(file_bytes "$root/$rel")"
    sha="$(shasum -a 256 "$root/$rel" | awk '{print $1}')"
    printf '%s\t%s\t%s\n' "$rel" "$bytes" "$sha" >> "$tmp"
  done <<EOF
$(pack_payload_paths "$root")
EOF
  jq -Rn --arg pack "$pack" --arg root "$RES_ROOT_REL" --argjson schema 2 '
    [inputs | split("\t") | {path: .[0], bytes: (.[1] | tonumber), sha256: .[2]}] as $files
    | {schema_version: $schema, pack: $pack, root: $root, files: $files}
  ' < "$tmp" > "$out" || { rm -f "$tmp"; return 1; }
  rm -f "$tmp"
}

# 计划行 → 推荐成员名（第二列）；用于构建后逐一确认 Resources/models/<name> 存在。
write_members_file() { # <stage_plan 输出> <输出文件>
  printf '%s\n' "$1" | awk -F'\t' 'NF >= 2 && $2 != "" { print $2 }' > "$2"
}

# 断言目录内没有第三方安装包（BlackHole 官方 pkg 不得再分发；其它安装器同样不放行）。
verify_no_installers() { # <目录>
  local hit
  hit="$(find "$1" -iname '*.pkg' -print -quit 2>/dev/null || true)"
  if [ -n "$hit" ]; then
    printf '出现第三方安装包：%s\n' "$hit" >&2
    return 1
  fi
  return 0
}

# 按 bundle-manifest.json 双向校验模型载荷：
#   - 清单结构/字段/路径合法，无重复；
#   - 清单列出的每个文件存在，字节与 sha256 一致；
#   - 实际模型载荷与清单完全一致（不多不少）。
verify_bundle_manifest() { # <resources_root> <manifest 文件> <pack>
  local root="$1" manifest="$2" pack="$3" rel bytes sha got listed actual
  [ -f "$manifest" ] || { echo "缺 ${BUNDLE_MANIFEST_NAME}：$manifest" >&2; return 1; }
  jq -e --arg pack "$pack" '
    .schema_version == 2 and .pack == $pack and .root == "Contents/Resources"
    and (.files | type == "array")
    and ((.files | length) == ([.files[].path] | unique | length))
  ' "$manifest" >/dev/null 2>&1 \
    || { echo "${BUNDLE_MANIFEST_NAME} 结构/字段不符（期望 pack=${pack}，root=${RES_ROOT_REL}，路径不重复）" >&2; return 1; }
  while IFS="$(printf '\t')" read -r rel bytes sha; do
    [ -n "$rel" ] || continue
    case "$rel" in ""|/*|*..*) echo "${BUNDLE_MANIFEST_NAME} 含非法路径：${rel}" >&2; return 1 ;; esac
    [ -f "$root/$rel" ] || { echo "${BUNDLE_MANIFEST_NAME} 列出的文件不存在：${rel}" >&2; return 1; }
    [ "$(file_bytes "$root/$rel")" = "$bytes" ] || { echo "字节数不符：${rel}" >&2; return 1; }
    got="$(shasum -a 256 "$root/$rel" | awk '{print $1}')"
    [ "$got" = "$sha" ] || { echo "sha256 不符：${rel}" >&2; return 1; }
  done < <(jq -r '.files[] | [.path, (.bytes | tostring), .sha256] | @tsv' "$manifest")
  make_tmp_file listed
  make_tmp_file actual
  jq -r '.files[].path' "$manifest" | LC_ALL=C sort > "$listed"
  pack_payload_paths "$root" > "$actual"
  if ! diff -u "$listed" "$actual" >&2; then
    echo "${BUNDLE_MANIFEST_NAME} 与实际模型载荷不一致（左=清单，右=实际）" >&2
    return 1
  fi
}

# 产物资源断言（构建后调用）：推荐包必须具备标记 + models + 清单且成员齐全；最小包三者都不存在。
verify_pack_resources() { # <resources_root> <pack> <成员名文件>
  local root="$1" pack="$2" members="$3" m
  if [ "$pack" = "minimal" ]; then
    [ ! -e "$root/$MODELS_RES_DIR" ] || { echo "最小包不应有 ${RES_ROOT_REL}/${MODELS_RES_DIR}" >&2; return 1; }
    [ ! -e "$root/$PACK_MARKER_NAME" ] || { echo "最小包不应有 ${RES_ROOT_REL}/${PACK_MARKER_NAME}" >&2; return 1; }
    [ ! -e "$root/$BUNDLE_MANIFEST_NAME" ] || { echo "最小包不应有 ${RES_ROOT_REL}/${BUNDLE_MANIFEST_NAME}" >&2; return 1; }
    return 0
  fi
  [ -d "$root/$MODELS_RES_DIR" ] || { echo "推荐包缺 ${RES_ROOT_REL}/${MODELS_RES_DIR}" >&2; return 1; }
  [ -f "$root/$PACK_MARKER_NAME" ] || { echo "推荐包缺 ${RES_ROOT_REL}/${PACK_MARKER_NAME}" >&2; return 1; }
  [ "$(jq -r '.pack // ""' "$root/$PACK_MARKER_NAME" 2>/dev/null)" = "recommended" ] \
    || { echo "${PACK_MARKER_NAME} 的 pack 不是 recommended" >&2; return 1; }
  [ "$(jq -r '.schema_version // 0' "$root/$PACK_MARKER_NAME" 2>/dev/null)" = "2" ] \
    || { echo "${PACK_MARKER_NAME} 的 schema_version 不是 2" >&2; return 1; }
  verify_bundle_manifest "$root" "$root/$BUNDLE_MANIFEST_NAME" "$pack" || return 1
  [ -n "$members" ] && [ -f "$members" ] || { echo "缺推荐成员清单：${members}" >&2; return 1; }
  while IFS= read -r m; do
    [ -n "$m" ] || continue
    [ -e "$root/$MODELS_RES_DIR/$m" ] || { echo "推荐包缺成员：${MODELS_RES_DIR}/${m}" >&2; return 1; }
  done < "$members"
}

# 资源叠加 JSON：两包都带许可；推荐包再加模型目录、包标记、暂存清单。
pack_overlay_json() { # <pack> <licenses_stage> <models_stage> <marker> <manifest>
  local pack="$1" lic="$2" models="$3" marker="$4" manifest="$5"
  if [ "$pack" = "recommended" ]; then
    jq -cn --arg ls "${lic}/" --arg ld "${LICENSES_RES_DIR}/" \
      --arg ms "${models}/" --arg md "${MODELS_RES_DIR}/" \
      --arg mf "$marker" --arg mn "$PACK_MARKER_NAME" \
      --arg bf "$manifest" --arg bn "$BUNDLE_MANIFEST_NAME" \
      '{bundle:{resources:{($ls):$ld,($ms):$md,($mf):$mn,($bf):$bn}}}'
  else
    jq -cn --arg ls "${lic}/" --arg ld "${LICENSES_RES_DIR}/" \
      '{bundle:{resources:{($ls):$ld}}}'
  fi
}

# 推荐包载荷：模型解压形态 + model-pack.json + bundle-manifest.json（三者放在同一暂存根）。
stage_recommended_payload() { # <stage_plan 输出>
  local plan="$1"
  stage_models_real "$plan"
  write_pack_marker "$MARKER_STAGE" || die "无法写 ${PACK_MARKER_NAME}。"
  write_bundle_manifest "$PACK_CACHE" "$MANIFEST_STAGE" recommended \
    || die "无法生成 ${BUNDLE_MANIFEST_NAME}（检查 jq 与暂存目录写权限）。"
  write_members_file "$plan" "$PACK_CACHE/members.txt"
  say "推荐包暂存：${MODELS_FILES} 个模型文件 + ${PACK_MARKER_NAME} + ${BUNDLE_MANIFEST_NAME}（${PACK_CACHE}）"
}

# 离线自检：用临时 fixture 覆盖命名、暂存解压、标记、清单双向校验、最小包否定、pkg 否定、资源叠加。
pack_selftest() {
  local T failures=0 plan orig
  make_tmp_dir T
  st_fail() { printf '[selftest] FAIL: %s\n' "$*" >&2; failures=$((failures + 1)); }
  st_ok() { printf '[selftest] ok: %s\n' "$*"; }
  expect_ok() { local label="$1"; shift; if "$@" >/dev/null 2>&1; then st_ok "$label"; else st_fail "$label"; fi; }
  expect_fail() { local label="$1"; shift; if "$@" >/dev/null 2>&1; then st_fail "${label}（本应失败）"; else st_ok "$label"; fi; }

  # 1. 命名
  if [ "$(pack_artifact_basename 1.2.3 minimal universal)" = "TongChuanXiang-1.2.3-minimal-universal.dmg" ] \
    && [ "$(pack_artifact_basename 1.2.3 recommended aarch64)" = "TongChuanXiang-1.2.3-recommended-aarch64.dmg" ]; then
    st_ok "产物命名"
  else
    st_fail "产物命名"
  fi

  # 2. fixture：vad 文件 + asr 归档（只留归档，强制走解压）
  mkdir -p "$T/fx/models/asr-dir"
  printf 'vad-bytes\n' > "$T/fx/models/vad.onnx"
  printf 'asr-weights\n' > "$T/fx/models/asr-dir/model.onnx"
  printf 'asr-tokens\n' > "$T/fx/models/asr-dir/tokens.txt"
  tar -cjf "$T/fx/models/asr-dir.tar.bz2" -C "$T/fx/models" asr-dir
  rm -r "$T/fx/models/asr-dir"
  cat > "$T/fx/manifest.json" <<EOF
{
  "schema_version": 2,
  "profiles": {
    "recommended": {"slots": {"vad": "vad", "asr": "asr"}},
    "minimal": {"slots": {"vad": "vad", "asr": "asr"}}
  },
  "models": [
    {"id": "vad", "name": "vad.onnx", "purpose": "vad", "core": true, "status": "verified",
     "size_bytes": $(file_bytes "$T/fx/models/vad.onnx"),
     "sha256": "$(shasum -a 256 "$T/fx/models/vad.onnx" | awk '{print $1}')",
     "urls": {"github": "https://example.invalid/vad.onnx"}},
    {"id": "asr", "name": "asr-dir", "purpose": "asr", "core": true, "status": "verified",
     "size_bytes": $(file_bytes "$T/fx/models/asr-dir.tar.bz2"),
     "sha256": "$(shasum -a 256 "$T/fx/models/asr-dir.tar.bz2" | awk '{print $1}')",
     "marker_files": ["model.onnx", "tokens.txt"],
     "urls": {"github": "https://example.invalid/asr-dir.tar.bz2"}}
  ]
}
EOF
  # 覆盖全局路径到 fixture（selftest 结束即退出，不恢复）
  MODELS_SRC="$T/fx/models"
  MODELS_MANIFEST="$T/fx/manifest.json"
  MODEL_PLAN_MANIFEST="$MODELS_MANIFEST"
  PROFILE="recommended"
  STAGE_ROOT="$T/stage"
  PACK_CACHE="$STAGE_ROOT/recommended"
  MODELS_STAGE="$PACK_CACHE/$MODELS_RES_DIR"
  LICENSES_STAGE="$PACK_CACHE/licenses"
  OVERRIDE_CACHE="$PACK_CACHE/.override-cache"
  MARKER_STAGE="$PACK_CACHE/$PACK_MARKER_NAME"
  MANIFEST_STAGE="$PACK_CACHE/$BUNDLE_MANIFEST_NAME"
  mkdir -p "$PACK_CACHE"
  plan="$(stage_plan)" || { st_fail "stage_plan"; return 1; }
  stage_models_real "$plan" || { st_fail "stage_models_real"; return 1; }
  if [ -f "$MODELS_STAGE/asr-dir/model.onnx" ]; then st_ok "归档解压为目录形态"; else st_fail "归档解压为目录形态"; fi
  if [ ! -e "$MODELS_STAGE/asr-dir.tar.bz2" ]; then st_ok "压缩包本体不随包"; else st_fail "压缩包本体不随包"; fi
  if ! { write_pack_marker "$MARKER_STAGE" && write_bundle_manifest "$PACK_CACHE" "$MANIFEST_STAGE" recommended; }; then
    st_fail "写标记/清单"; return 1
  fi
  write_members_file "$plan" "$PACK_CACHE/members.txt"
  expect_ok "推荐包资源校验通过" verify_pack_resources "$PACK_CACHE" recommended "$PACK_CACHE/members.txt"
  if [ "$(jq -r '.files | length' "$MANIFEST_STAGE")" = "4" ]; then st_ok "清单文件数（标记+3 个模型文件）"; else st_fail "清单文件数"; fi
  expect_ok "清单字节/sha 与实际一致" verify_bundle_manifest "$PACK_CACHE" "$MANIFEST_STAGE" recommended

  printf 'extra\n' > "$MODELS_STAGE/extra.bin"
  expect_fail "清单外文件被拒绝" verify_pack_resources "$PACK_CACHE" recommended "$PACK_CACHE/members.txt"
  rm -f "$MODELS_STAGE/extra.bin"
  orig="$(cat "$MODELS_STAGE/asr-dir/tokens.txt")"
  printf 'asr-T0KENS\n' > "$MODELS_STAGE/asr-dir/tokens.txt"
  expect_fail "同长度内容变更被 sha256 拒绝" verify_bundle_manifest "$PACK_CACHE" "$MANIFEST_STAGE" recommended
  printf '%s\n' "$orig" > "$MODELS_STAGE/asr-dir/tokens.txt"
  expect_ok "恢复后重新通过" verify_bundle_manifest "$PACK_CACHE" "$MANIFEST_STAGE" recommended

  # 3. 最小包否定断言
  mkdir -p "$T/min/licenses"
  printf 'x\n' > "$T/min/licenses/Apache-2.0.txt"
  expect_ok "最小包（无模型/标记/清单）通过" verify_pack_resources "$T/min" minimal ""
  mkdir -p "$T/min/$MODELS_RES_DIR"
  expect_fail "最小包有 models/ 被拒绝" verify_pack_resources "$T/min" minimal ""
  rm -r "$T/min/$MODELS_RES_DIR"
  write_pack_marker "$T/min/$PACK_MARKER_NAME"
  expect_fail "最小包有包标记被拒绝" verify_pack_resources "$T/min" minimal ""
  rm -f "$T/min/$PACK_MARKER_NAME"
  printf '{}\n' > "$T/min/$BUNDLE_MANIFEST_NAME"
  expect_fail "最小包有暂存清单被拒绝" verify_pack_resources "$T/min" minimal ""

  # 4. 第三方安装器否定
  mkdir -p "$T/app"
  expect_ok "空目录无 pkg" verify_no_installers "$T/app"
  printf 'pkg\n' > "$T/app/BlackHole-2ch.pkg"
  expect_fail "BlackHole*.pkg 被拒绝" verify_no_installers "$T/app"

  # 5. 资源叠加
  rec_json="$(pack_overlay_json recommended "$T/rec-lic" "$T/rec-models" "$MARKER_STAGE" "$MANIFEST_STAGE")"
  min_json="$(pack_overlay_json minimal "$T/min-lic" "" "" "")"
  if printf '%s' "$rec_json" | jq -e '.bundle.resources | (keys | length) == 4' >/dev/null 2>&1; then
    st_ok "推荐包资源叠加（许可+模型+标记+清单）"
  else
    st_fail "推荐包资源叠加"
  fi
  if printf '%s' "$min_json" | jq -e '.bundle.resources | (keys | length) == 1' >/dev/null 2>&1; then
    st_ok "最小包资源叠加（仅许可）"
  else
    st_fail "最小包资源叠加"
  fi

  if [ "$failures" -eq 0 ]; then
    printf 'selftest OK\n'
    return 0
  fi
  printf 'selftest 失败 %s 项\n' "$failures" >&2
  return 1
}

# 构建一个包：独立输出/暂存目录 → 暂存 → 构建 → 产物自校验 → 签名 → dmg。
build_one_pack() { # <minimal|recommended>
  local pack="$1" plan="" res members_file got_files
  setup_pack_paths "$pack"
  say ""
  say "== 构建 ${pack} 包（目标 ${TRIPLE}）=="
  safe_rm_rf "$PACK_DIST" "$DIST" || die "拒绝清理输出目录 $PACK_DIST"
  mkdir -p "$PACK_DIST"
  safe_rm_rf "$PACK_CACHE" "$STAGE_ROOT" || die "拒绝清理暂存目录 $PACK_CACHE"
  mkdir -p "$PACK_CACHE"

  if [ "$pack" = "recommended" ]; then
    plan="$(stage_plan)" || die "无法计算推荐包成员（见上方原因）。下一步：bash scripts/fetch-models.sh，或改用 --pack minimal。"
    stage_recommended_payload "$plan"
  else
    say "最小包：不含 ${MODELS_RES_DIR}/、无 ${PACK_MARKER_NAME} 与 ${BUNDLE_MANIFEST_NAME}。"
  fi
  stage_licenses_real

  # 先删掉上一次/上一包的 app bundle，避免 tauri 只更新资源时残留上一包的 models/标记。
  APP="$APP_GLOB/$APP_DISPLAY_NAME.app"
  safe_rm_rf "$APP" "$APP_GLOB" || die "拒绝清理旧 app bundle $APP"

  OVERLAY_JSON="$(pack_overlay_json "$pack" "$LICENSES_STAGE" "$MODELS_STAGE" "$MARKER_STAGE" "$MANIFEST_STAGE")" \
    || die "无法生成 bundle.resources 覆盖配置（jq）。"
  make_tmp_file OVERLAY_FILE
  printf '%s\n' "$OVERLAY_JSON" > "$OVERLAY_FILE"
  say "-- 构建系统翻译 helper（Apple Translation 独立可执行）"
  bash "$ROOT/scripts/build-system-mt-helper.sh" "$TRIPLE" || die "系统翻译 helper 编译失败（需要 Xcode Command Line Tools 的 swiftc）。"
  say "-- 构建 ${pack} 包（覆盖配置 ${OVERLAY_FILE}；许可文本随包）"
  pnpm -C apps/desktop tauri build --target "$TRIPLE" --bundles app --config "$OVERLAY_FILE"
  [ -d "$APP" ] || die "没有生成 ${APP}。向上翻看 cargo/tauri 的报错；universal 失败可先 --arch aarch64（见 docs/pitfalls.md 第 9 条）。"

  # 系统翻译 helper 架构断言（P2-4）：universal 包不得只带宿主架构。
  HELPER_BIN="$APP/Contents/MacOS/system-mt-helper"
  [ -f "$HELPER_BIN" ] || die "产物缺少系统翻译 helper（externalBin 未随包）：$HELPER_BIN"
  HELPER_ARCHS="$(lipo -archs "$HELPER_BIN" 2>/dev/null || true)"
  [ -n "$HELPER_ARCHS" ] || die "系统翻译 helper 不是有效的 Mach-O：$HELPER_BIN"
  case "$TRIPLE" in
    universal-apple-darwin)
      for a in arm64 x86_64; do
        case " $HELPER_ARCHS " in
          *" $a "*) ;;
          *) die "universal 包的系统翻译 helper 缺少 ${a} 架构（实际：${HELPER_ARCHS}）。检查 build-system-mt-helper.sh 是否 lipo 合并了两份。" ;;
        esac
      done
      ;;
    aarch64-apple-darwin)
      case " $HELPER_ARCHS " in
        *" arm64 "*) ;;
        *) die "系统翻译 helper 架构不是 arm64（实际：${HELPER_ARCHS}）。" ;;
      esac
      ;;
    x86_64-apple-darwin)
      case " $HELPER_ARCHS " in
        *" x86_64 "*) ;;
        *) die "系统翻译 helper 架构不是 x86_64（实际：${HELPER_ARCHS}）。" ;;
      esac
      ;;
  esac
  say "系统翻译 helper：${HELPER_BIN}（架构：${HELPER_ARCHS}）"

  # 产物资源断言：推荐包按 bundle-manifest 双向校验 + 成员齐全；最小包三项否定。
  res="$APP/Contents/Resources"
  if [ "$pack" = "recommended" ]; then
    members_file="$PACK_CACHE/members.txt"
    verify_pack_resources "$res" recommended "$members_file" \
      || die "推荐包产物校验失败（${BUNDLE_MANIFEST_NAME} 与实际文件不一致或成员缺失）。"
    got_files="$(find "$res/$MODELS_RES_DIR" -type f | wc -l | tr -d ' ')"
    [ "$got_files" = "$MODELS_FILES" ] || die "随包模型文件数 ${got_files} 与暂存结果 ${MODELS_FILES} 不符，产物不可用。"
    say "随包模型：${got_files} 个文件，$(du -sh "$res/$MODELS_RES_DIR" | cut -f1)（${BUNDLE_MANIFEST_NAME} 逐文件校验通过）"
  else
    verify_pack_resources "$res" minimal "" || die "最小包产物不应带模型/标记/暂存清单。"
    say "最小包：${RES_ROOT_REL}/${MODELS_RES_DIR}、${PACK_MARKER_NAME}、${BUNDLE_MANIFEST_NAME} 均不存在（符合预期）。"
  fi

  # 随包许可文本与 notices：Contents/Resources/licenses/ 下每份都必须存在且非空（bundle.resources 覆盖未生效会在这里暴露）
  LIC_RES="$res/$LICENSES_RES_DIR"
  for f in $LICENSE_FILES "$NOTICES_FILE"; do
    [ -s "$LIC_RES/$f" ] || die "产物缺少随包许可文件 Contents/Resources/${LICENSES_RES_DIR}/${f}：检查 bundle.resources 覆盖配置与 notices 生成步骤。"
  done
  say "随包许可文本：$(find "$LIC_RES" -type f | wc -l | tr -d ' ') 个文件（Contents/Resources/${LICENSES_RES_DIR}/，含 ${NOTICES_FILE}）"
  # 验收 15：产物不得夹带 BlackHole 官方 pkg 或其它第三方安装包。
  verify_no_installers "$APP" || die "产物内出现第三方安装包（*.pkg）；BlackHole 官方 pkg 不得再分发，检查 build-dmg staging 与 bundle.resources。"

  # 发布产物不得含 e2e 测试钩子（N-971；--features e2e-hooks 只用于 scripts/e2e-setup.sh 的测试构建）
  bash "$ROOT/scripts/check-e2e-hooks-absent.sh" "$APP" || die "发布产物含 e2e 钩子，拒绝继续。"

  # ---- 复核 Info.plist
  PLIST="$APP/Contents/Info.plist"
  plist_get() { plutil -extract "$1" raw -o - "$PLIST" 2>/dev/null || true; }
  [ "$(plist_get CFBundleIdentifier)" = "$BUNDLE_ID" ] || die "产物 CFBundleIdentifier 不是 ${BUNDLE_ID}。"
  [ -n "$(plist_get NSMicrophoneUsageDescription)" ] || die "产物 Info.plist 缺 NSMicrophoneUsageDescription（检查 src-tauri/Info.plist 是否被合并）。"
  [ -n "$(plist_get NSAudioCaptureUsageDescription)" ] || die "产物 Info.plist 缺 NSAudioCaptureUsageDescription。"
  [ -n "$(plist_get NSLocalNetworkUsageDescription)" ] || die "产物 Info.plist 缺 NSLocalNetworkUsageDescription（同网络看字幕，ADR-0022）。"
  [ "$(plist_get LSUIElement)" = "true" ] || warn "产物 LSUIElement 不是 true（菜单栏常驻应用应为 true）。"

  # ---- 签名：由内到外逐个，不用 --deep
  sign_one() { codesign --force --timestamp=none --entitlements "$ENTITLEMENTS" -s "$SIGN_ID" "$1"; }
  MAIN_EXEC="$APP/Contents/MacOS/$(plist_get CFBundleExecutable)"
  say "-- 签名（由内到外）"
  # 嵌套 Mach-O 并行签（lib/signing-common.sh；PTT_SIGN_JOBS 可调并发），失败汇总后整体退出非 0
  sign_nested_parallel "$APP" "$MAIN_EXEC" "$ENTITLEMENTS" "$SIGN_ID" || die "嵌套 Mach-O 签名失败，已中止（见上面的文件清单）。"
  say "  签主可执行文件 $MAIN_EXEC"
  sign_one "$MAIN_EXEC"
  say "  签 $APP"
  sign_one "$APP"

  # ---- 校验
  codesign --verify --deep --strict --verbose=2 "$APP"
  DR_RAW="$(codesign -d -r- "$APP" 2>&1)"
  DR="$(extract_dr "$DR_RAW")"
  say "DR：$DR"
  if [ "$SIGN_ID" != "-" ]; then
    low="$(printf '%s' "$SIGN_ID" | tr 'A-F' 'a-f')"
    case "$DR" in
      *"identifier \"$BUNDLE_ID\""*"H\"$low\""*) say "DR 校验通过：含固定 bundle id 与固定证书 SHA-1。" ;;
      *) die "DR 不含预期的 identifier/证书 SHA-1，授权不会稳定。检查签名身份。" ;;
    esac
  fi

  # ---- dmg（包目录内先写临时文件，成功后才改名）
  mkdir -p "$PACK_DIST"
  safe_rm_rf "$STAGE" "$PACK_DIST" || die "拒绝清理 $STAGE"
  mkdir -p "$STAGE"
  register_cleanup "$STAGE" "$PACK_DIST"
  TMP_DMG="$PACK_DIST/.$(basename "$PACK_DMG").tmp.$$"
  register_cleanup "$TMP_DMG" "$PACK_DIST"
  ditto "$APP" "$STAGE/$APP_DISPLAY_NAME.app"
  ln -s /Applications "$STAGE/Applications"
  cp "$FIRST_OPEN_SRC" "$STAGE/首次打开.txt" || die "复制《首次打开.txt》进 DMG staging 失败：${FIRST_OPEN_SRC}"
  [ -s "$STAGE/首次打开.txt" ] || die "DMG staging 里的《首次打开.txt》为空：${FIRST_OPEN_SRC}"
  verify_no_installers "$STAGE" || die "DMG staging 出现第三方安装包（*.pkg）；BlackHole 官方 pkg 不得再分发。"
  hdiutil create -volname "$APP_DISPLAY_NAME" -srcfolder "$STAGE" -ov -format UDZO "$TMP_DMG" >/dev/null \
    || die "hdiutil 打 dmg 失败（磁盘空间不足？）。上一次的 ${PACK_DMG} 未被改动。"
  [ -s "$TMP_DMG" ] || die "生成的 dmg 为空。上一次的 ${PACK_DMG} 未被改动。"
  mv -f "$TMP_DMG" "$PACK_DMG"
  ( cd "$PACK_DIST" && shasum -a 256 "$(basename "$PACK_DMG")" > "$(basename "$PACK_DMG").sha256" )
  say "DMG：${PACK_DMG}（$(du -h "$PACK_DMG" | cut -f1)）"
  cat "$PACK_DMG.sha256"
}

# 安装：--install 只允许单包构建（解析阶段已拒绝 both）。
install_built_app() {
  APP="$APP_GLOB/$APP_DISPLAY_NAME.app"
  if pgrep -x "$(plutil -extract CFBundleExecutable raw -o - "$APP/Contents/Info.plist" 2>/dev/null)" >/dev/null 2>&1; then
    die "$APP_DISPLAY_NAME 正在运行。先从菜单栏图标选“退出”，再重试 --install。"
  fi
  [ -n "$APP_DISPLAY_NAME" ] || die "APP_DISPLAY_NAME 为空，拒绝操作 /Applications"
  DEST="/Applications/$APP_DISPLAY_NAME.app"
  NEW="/Applications/.$APP_DISPLAY_NAME.new.$$.app"
  register_cleanup "$NEW" "/Applications"
  ditto "$APP" "$NEW" || die "复制到 /Applications 失败（权限/磁盘？）。旧版本未被改动。"
  codesign --verify --deep --strict "$NEW" || die "复制后的 app 签名校验失败，旧版本未被改动。"
  # 原子替换：旧版先改名挪开，新版就位失败则旧版改名放回（common.sh 的 atomic_replace_dir）
  atomic_replace_dir "$NEW" "$DEST" || die "替换 $DEST 失败；已尽力保留旧版本（见上方提示）。"
  say "已安装到 $DEST"
  say "下一步：首次安装后运行 bash scripts/verify-signing-dr.sh --record；之后每次重装都运行 --check。"
}

# ====================== 预检与主流程 ======================

# 通用预检（两包都跑；只读）。空跑只警告。
preflight_common() {
  [ "$(uname -s)" = "Darwin" ] || pre_fail "只支持 macOS。"
  if [ "$(uname -s)" = "Darwin" ]; then
    ver="$(sw_vers -productVersion 2>/dev/null || echo 0)"
    major="${ver%%.*}"
    if [ "${major:-0}" -lt 15 ]; then
      pre_fail "系统 $ver 低于 15.0（最低支持版本）。"
    fi
  fi
  for tool in cargo pnpm codesign hdiutil security plutil shasum ditto file find; do
    command -v "$tool" >/dev/null 2>&1 || pre_fail "缺少命令：${tool}。"
  done

  # bundle id 永不改（jq 读取 tauri.conf.json 顶层 identifier）
  command -v jq >/dev/null 2>&1 || pre_fail "缺少 jq。下一步：brew install jq（或先运行 bash scripts/bootstrap.sh）。"
  CONF_ID="$(jq -r '.identifier // empty' "$TAURI_DIR/tauri.conf.json" 2>/dev/null || true)"
  [ "$CONF_ID" = "$BUNDLE_ID" ] || pre_fail "tauri.conf.json 的 identifier 是“${CONF_ID}”，必须是 ${BUNDLE_ID}（bundle id 永不更改，改了 TCC 授权全部作废）。"
  [ -f "$TAURI_DIR/Info.plist" ] || pre_fail "缺少 $TAURI_DIR/Info.plist。"
  [ -f "$ENTITLEMENTS" ] || pre_fail "缺少 ${ENTITLEMENTS}。"

  # 随包许可文本（分发条件：模型/语料正文 + 生成 notices 的源数据）
  for f in $LICENSE_FILES; do
    [ -s "$LICENSES_SRC/$f" ] || pre_fail "缺少随包许可文本 assets/licenses/${f}（或为空）。下一步：从仓库恢复该文件，或核对 THIRD_PARTY_LICENSES.md 的来源链接。"
  done
  cargo about --version >/dev/null 2>&1 || pre_fail "缺少 cargo-about，无法生成 third-party-notices.html。下一步：cargo install cargo-about（版本与 CI 一致），或先运行 bash scripts/bootstrap.sh --with-dev-tools。"

  # DMG 根目录说明文件（与发布页/README/pitfalls 同一套首次打开与升级步骤）
  [ -s "$FIRST_OPEN_SRC" ] || pre_fail "缺 DMG 说明文件 assets/首次打开.txt（或为空）。下一步：从仓库恢复该文件。"

  # rust target（不自动 rustup target add：需联网，由你决定）
  if command -v rustup >/dev/null 2>&1; then
    installed="$(rustup target list --installed 2>/dev/null || true)"
    need="$TRIPLE"; [ "$TRIPLE" = "universal-apple-darwin" ] && need="aarch64-apple-darwin x86_64-apple-darwin"
    for t in $need; do
      printf '%s\n' "$installed" | grep -qx "$t" || pre_fail "缺 rust target ${t}。下一步（需联网）：rustup target add ${t}，或改用 --arch aarch64。"
    done
  fi
  [ -d "$ROOT/apps/desktop/node_modules" ] || pre_fail "缺前端依赖。下一步：pnpm -C apps/desktop install。"
  # sherpa-onnx 静态库归档（build.rs 按 target 读取，缺则 cargo 编译阶段才报错）：universal 需要 arm64 与 x64 两份
  SHERPA_DIR="${SHERPA_ONNX_ARCHIVE_DIR:-$ROOT/.cache/sherpa-libs}"
  case "$ARCH" in universal) sherpa_need="osx-arm64 osx-x64" ;; aarch64) sherpa_need="osx-arm64" ;; *) sherpa_need="osx-x64" ;; esac
  for s in $sherpa_need; do
    ls "$SHERPA_DIR"/sherpa-onnx-v*-"$s"-static-lib.tar.bz2 >/dev/null 2>&1 || pre_fail "缺 sherpa-onnx 静态库（${s}）：${SHERPA_DIR}。下一步：bash scripts/fetch-sherpa-libs.sh（默认下载 arm64 与 x64 两份，或 --arch 指定）。"
  done
}

# 推荐包预检：模型目录/verify-models、status 门禁、e2e 发布门禁、打包就绪总检。
preflight_recommended() {
  if [ ! -d "$MODELS_SRC" ]; then
    pre_fail "推荐包需要模型目录 ${MODELS_SRC}，但它不存在。下一步：bash scripts/fetch-models.sh 下载，或改用 --pack minimal。"
    return 0
  fi
  vrc=0
  vout="$(MODELS_DIR="$MODELS_SRC" MANIFEST="$MODELS_MANIFEST" with_timeout 900 bash "$ROOT/scripts/verify-models.sh" --profile "$PROFILE" 2>&1)" || vrc=$?
  if [ "$vrc" != "0" ]; then
    printf '%s\n' "$vout" | tail -n 20 >&2
    pre_fail "模型未通过校验（verify-models 退出码 ${vrc}），推荐包不打。下一步：bash scripts/fetch-models.sh（补缺、重下不符项）后重试，或改用 --pack minimal。"
  else
    say "模型校验通过（verify-models --profile ${PROFILE}）。"
  fi
  # 清单状态门禁（B136）：随包模型（profiles.recommended 成员）的 status 必须为 verified；未确认（needs_fetch/needs_review 等）的不得静默随包
  # --allow-needs-review 只放行 needs_review；needs_fetch/无 status 等其它非 verified 仍拒绝
  member_ids_json="$(model_plan_members_json "$PROFILE")" \
    || pre_fail "清单 $MODELS_MANIFEST 的 $PROFILE 计划解析失败，无法做状态门禁。"
  unverified="$(jq -r --argjson ids "$member_ids_json" '.models[] | select(.id as $id | $ids | index($id)) | select((.status // "") != "verified") | select((.status // "") != "needs_review") | "\(.id)(\(.status // "无 status"))"' "$MODELS_MANIFEST" | paste -sd' ' -)" \
    || pre_fail "清单 $MODELS_MANIFEST 解析失败，无法做状态门禁。"
  needs_review_ids="$(jq -r --argjson ids "$member_ids_json" '.models[] | select(.id as $id | $ids | index($id)) | select((.status // "") == "needs_review") | .id' "$MODELS_MANIFEST" | paste -sd' ' -)" \
    || pre_fail "清单 $MODELS_MANIFEST 解析失败，无法做状态门禁。"
  if [ -n "$unverified" ]; then
    pre_fail "随包模型存在 status≠verified 的条目：${unverified}，推荐包拒绝打包（--allow-needs-review 也不放行这些）。下一步：核对 spec/models-manifest.json 对应条目（确认后改为 verified），或改用 --pack minimal。"
  fi
  if [ -n "$needs_review_ids" ]; then
    if [ "$ALLOW_NR" = "1" ]; then
      warn "=================================================================="
      warn "已用 --allow-needs-review 放行下列“许可/音质未评审”的随包模型：$needs_review_ids"
      warn "仅限个人自用，不得对外分发这个安装包。评审通过后把清单 status 改为 verified 即可去掉此开关。"
      warn "=================================================================="
    else
      pre_fail "随包模型存在 status=needs_review（许可/音质待评审）的条目：${needs_review_ids}，推荐包拒绝打包。下一步：评审后改清单 status 为 verified；个人自用不分发构建可加 --allow-needs-review。"
    fi
  fi
  # e2e 发布门禁（tests/e2e/README.md）：同提交 L1+L2 通过 + 24 小时内 L3 通过。两层分开判：
  #   L1/L2 来源三选一：本地报告（默认）/ 同一提交的 CI 产物（--e2e-ci-evidence）/ 显式跳过（--allow-e2e-unverified，只豁免这一层）；
  #   L3（真机层）始终检查，没有证据就失败——除非 --allow-real-device-missing 明确声明本次不带真机验证。
  if [ "$STAGE_ONLY" != "1" ]; then
    e2e_runs="$ROOT/.cache/e2e"
    if [ -n "$E2E_CI_EVIDENCE" ]; then
      e2e_sha="$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || true)"
      [ -n "$e2e_sha" ] || pre_fail "取不到当前提交的 git sha，无法把 CI 证据绑定到构建提交。下一步：在 git 检出里构建（发布 workflow 会自动带 sha）。"
      for f in "$E2E_CI_EVIDENCE/l1/report-l1.json" "$E2E_CI_EVIDENCE/ci/junit.xml" "$E2E_CI_EVIDENCE/realtime/junit.xml"; do
        [ -f "$f" ] || pre_fail "缺少 CI 证据 ${f}：该提交的 CI 里 E2E evidence gate 没有产出这三份 artifact（作业可能被跳过或因排队取消）。下一步：确认该提交的 CI 运行里 E2E evidence gate 为 success，失败或被取消就 gh run rerun <id> --failed；纯文档提交不触发 Rust 作业，需换一个跑过 Rust 作业的提交，或手动用 rust_tests_required=true 触发 CI。"
      done
      if [ -e "$ROOT/.cache/e2e-ci" ]; then
        rm -r "$ROOT/.cache/e2e-ci" || pre_fail "无法清空 $ROOT/.cache/e2e-ci（权限或文件系统错误）：不能保证判定只用本次提交的 CI 证据。"
      fi
      crc=0; cout="$(PYTHONPATH="$ROOT/tests/e2e" python3 -m ptt_e2e.gate --ci \
        --sha "$e2e_sha" --run-dir "$ROOT/.cache/e2e-ci/$e2e_sha" \
        --l1-report "$E2E_CI_EVIDENCE/l1/report-l1.json" \
        --junit "ci=$E2E_CI_EVIDENCE/ci/junit.xml" \
        --junit "realtime=$E2E_CI_EVIDENCE/realtime/junit.xml" \
        --manifest "$ROOT/tests/e2e/ci-expectations.toml" 2>&1)" || crc=$?
      printf '%s\n' "$cout" | sed 's/^/  /' >&2
      if [ "$crc" != "0" ]; then
        pre_fail "同一提交的 CI 证据没有通过机械门禁：不要用 --allow-e2e-unverified 掩盖，先修上面点名的用例或下限。"
      fi
      e2e_runs="$ROOT/.cache/e2e-ci"
    fi
    if [ "$ALLOW_E2E_UNVERIFIED" = "1" ]; then
      warn "=================================================================="
      warn "已用 --allow-e2e-unverified 跳过 L1/L2 计算证据门禁：本次推荐包没有同提交 L1/L2 证据。"
      warn "真机层（L3）仍然检查；发布构建请改用 --e2e-ci-evidence <dir> 读取该提交的 CI 产物。"
      warn "=================================================================="
    elif [ -n "$E2E_CI_EVIDENCE" ]; then
      : # L1/L2 已由上面的 --ci 重算判定
    else
      l12rc=0; l12out="$(PTT_E2E_RUNS="$e2e_runs" PYTHONPATH="$ROOT/tests/e2e" python3 -m ptt_e2e.gate --l12-only 2>&1)" || l12rc=$?
      printf '%s\n' "$l12out" | sed 's/^/  /' >&2
      if [ "$l12rc" != "0" ]; then
        pre_fail "同提交 L1+L2 报告未通过。下一步：bash scripts/e2e.sh --level all（一次跑完并写进同一份 report.json）；确需跳过计算证据加 --allow-e2e-unverified。"
      fi
    fi
    l3rc=0; l3out="$(PYTHONPATH="$ROOT/tests/e2e" python3 -m ptt_e2e.gate --l3-only 2>&1)" || l3rc=$?
    printf '%s\n' "$l3out" | sed 's/^/  /' >&2
    if [ "$l3rc" != "0" ]; then
      if [ "$ALLOW_REAL_DEVICE_MISSING" = "1" ]; then
        warn "=================================================================="
        warn "已用 --allow-real-device-missing：本次推荐包的真机层（L3）未验证。"
        warn "=================================================================="
      else
        pre_fail "真机层（L3）没有证据：CI 与自动化都替代不了真机，发布前须人工跑一遍。下一步：bash scripts/e2e.sh --level l3（缺授权看 bash scripts/e2e-doctor.sh）；确认本次可以不带真机验证发布后，加 --allow-real-device-missing（会醒目警告，产物不声称真机层已验证）。"
      fi
    fi
  fi
  # 打包就绪总检（scripts/packaging-readiness.sh，只检查不补）：红项一律拒绝；黄项须有对应放行（needs_review 用 --allow-needs-review，其余用 --allow-yellow）
  # 空跑时只打印计数，不列条目名（避免与“将随包/排除”的计划输出混淆）
  # --stage-only 只复查暂存裁剪结果（不构建不签名），不做总检
  ra=""; [ "$ADHOC" = "1" ] && ra="--adhoc"
  rrc=0; rjson=""
  if [ "$STAGE_ONLY" = "1" ]; then
    rjson='{"summary":{"red":0,"yellow":0,"green":0},"items":[]}'
  else
    rjson="$(bash "$ROOT/scripts/packaging-readiness.sh" --json --no-fix --arch "$ARCH" $ra 2>/dev/null)" || rrc=$?
  fi
  if [ "$rrc" = "2" ] || ! printf '%s' "$rjson" | jq -e '.summary' >/dev/null 2>&1; then
    pre_fail "打包就绪总检无法运行（退出码 ${rrc}）。下一步：bash scripts/packaging-readiness.sh 看原因。"
  else
    r_red="$(printf '%s' "$rjson" | jq -r '.summary.red')"
    # optional_download：可选模型未装（Kokoro/BlackHole pkg），推荐包不随 optional，应用内按需下载，默认放行
    allowed_keys='["adhoc_signing","optional_download"]'
    [ "$ALLOW_NR" = "1" ] && allowed_keys='["adhoc_signing","optional_download","needs_review"]'
    if [ "$ALLOW_YELLOW" = "1" ]; then
      r_block=0; r_block_list=""
    else
      r_block="$(printf '%s' "$rjson" | jq -r --argjson ok "$allowed_keys" '[.items[] | select(.level=="yellow") | select(.key as $k | $ok | index($k) | not)] | length')"
      r_block_list="$(printf '%s' "$rjson" | jq -r --argjson ok "$allowed_keys" '.items[] | select(.level=="yellow") | select(.key as $k | $ok | index($k) | not) | "  [黄] \(.group)/\(.item)（\(.who)：\(.next)）"')"
    fi
    r_list_red="$(printf '%s' "$rjson" | jq -r '.items[] | select(.level=="red") | "  [红] \(.group)/\(.item)（\(.who)：\(.next)）"')"
    if [ "$r_red" != "0" ]; then
      if [ "$DRY_RUN" = "1" ]; then pre_fail "打包就绪总检有 $r_red 个红项（详见 bash scripts/packaging-readiness.sh）。"
      else printf '%s\n' "$r_list_red" >&2; pre_fail "打包就绪总检有 $r_red 个红项，推荐包拒绝打包。下一步：bash scripts/packaging-readiness.sh（会补可补的资源），按“谁来做”处理其余。"; fi
    fi
    if [ "$r_block" != "0" ]; then
      if [ "$DRY_RUN" = "1" ]; then pre_fail "打包就绪总检有 $r_block 个未放行的黄项（详见 bash scripts/packaging-readiness.sh；放行见 --allow-needs-review / --allow-yellow）。"
      else printf '%s\n' "$r_block_list" >&2; pre_fail "打包就绪总检有 $r_block 个未放行的黄项（需用户操作/评审/批准）。下一步：处理它们，或明知如此时加 --allow-yellow（needs_review 项用 --allow-needs-review）。"; fi
    fi
    if [ "$r_red" = "0" ] && [ "$r_block" = "0" ] && [ "$STAGE_ONLY" = "0" ]; then say "打包就绪总检通过（scripts/packaging-readiness.sh）。"; fi
  fi
}

# 签名身份：固定证书 SHA-1（顺序：PTT_SIGN_SHA1 → cert-sha1.txt 首行 → 钥匙串里唯一的同名证书，与 packaging-readiness.sh 一致）
resolve_sign_id() {
  SIGN_ID=""
  SHA="${PTT_SIGN_SHA1:-}"
  [ -n "$SHA" ] || { [ -s "$SHA1_FILE" ] && SHA="$(head -n 1 "$SHA1_FILE")"; } || true
  SHA="$(normalize_sha1 "$SHA")"
  if [ -z "$SHA" ]; then
    krc=0; ksha="$(cert_sha1_in_keychain)" || krc=$?
    if [ "$krc" = 2 ] && [ "$ADHOC" = "0" ]; then
      pre_fail "登录钥匙串里有多份名为“${CERT_NAME}”的证书，无法确定用哪份。下一步：在“钥匙串访问”里保留最早创建的一份、删除其余后重跑；或把要用的 SHA-1 写进 ${SHA1_FILE} / 设 PTT_SIGN_SHA1。"
    elif [ -n "$ksha" ]; then
      SHA="$(normalize_sha1 "$ksha")"
      # 命中后回写 cert-sha1.txt 供下次走快路径；只在目录已存在且可写时写，--dry-run 不写任何文件
      if [ "$DRY_RUN" = "0" ] && [ -d "$SIGN_STATE_DIR" ] && [ -w "$SIGN_STATE_DIR" ]; then printf '%s\n' "$SHA" > "$SHA1_FILE" || true; fi
    fi
  fi
  if [ -n "$SHA" ]; then
    identities="$(security find-identity -p codesigning 2>/dev/null || true)"
    if grep -qi -- "$SHA" <<<"$identities"; then
      SIGN_ID="$SHA"
      say "签名身份：固定证书 ${CERT_NAME}（SHA-1 ${SHA}）"
    else
      [ "$ADHOC" = "1" ] || pre_fail "钥匙串里找不到 SHA-1 为 $SHA 的代码签名身份。下一步：确认登录钥匙串已解锁；证书丢失则用备份 .p12 导入，或重新 bash scripts/make-signing-cert.sh --apply（授权需重新给一次）。"
    fi
  elif [ "$ADHOC" = "0" ]; then
    pre_fail "还没有固定自签证书。下一步：bash scripts/make-signing-cert.sh --apply；只想临时试跑可加 --adhoc（授权每次都会失效）。"
  fi
  if [ -z "$SIGN_ID" ]; then
    [ "$ADHOC" = "1" ] && { SIGN_ID="-"; warn "使用 ad-hoc 签名：每次构建 cdhash 都变，麦克风/系统音频授权需要重新给（向导会提示）。"; }
  fi
}

# 产物目录：读 CARGO_TARGET_DIR（B137）；相对路径按仓库根解析
CARGO_OUT="${CARGO_TARGET_DIR:-$ROOT/target}"
case "$CARGO_OUT" in /*) ;; *) CARGO_OUT="$ROOT/$CARGO_OUT" ;; esac
APP_GLOB="$CARGO_OUT/$TRIPLE/release/bundle/macos"
BUILD_CMD="pnpm -C apps/desktop tauri build --target $TRIPLE --bundles app --config <临时覆盖文件>"

# ---- 离线自检（不构建、不联网、不写 dist/）
if [ "$SELFTEST" = "1" ]; then
  pack_selftest
  exit $?
fi

say "== 本机构建（目标 ${TRIPLE}，版本 ${VERSION}）$( [ "$DRY_RUN" = "1" ] && printf '：空跑，不做任何改动' ) =="
say "包类型：${PACK_MODE}（${PACKS[*]}；推荐包模型随包，最小包不含模型）"

# ---- 1. 预检（只读）
preflight_common
if pack_included recommended; then
  PROFILE="recommended"
  preflight_recommended
fi

# ---- 2. --stage-only：只暂存推荐包载荷（含模型校验与标记/暂存清单），不构建、不签名
if [ "$STAGE_ONLY" = "1" ]; then
  for p in "${PACKS[@]}"; do
    setup_pack_paths "$p"
    safe_rm_rf "$PACK_CACHE" "$STAGE_ROOT" || die "拒绝清理暂存目录 $PACK_CACHE"
    mkdir -p "$PACK_CACHE"
    if [ "$p" = "recommended" ]; then
      plan="$(stage_plan)" || die "无法计算推荐包成员（见上方原因）。下一步：bash scripts/fetch-models.sh。"
      stage_recommended_payload "$plan"
      say "--stage-only：推荐包载荷已暂存到 ${PACK_CACHE}（models/、${PACK_MARKER_NAME}、${BUNDLE_MANIFEST_NAME}）"
    else
      say "--stage-only：最小包不含模型，无暂存载荷"
    fi
  done
  exit 0
fi

# ---- 3. 签名身份
resolve_sign_id

# ---- 4. 空跑：打印每包计划与产物名后退出
if [ "$DRY_RUN" = "1" ]; then
  say ""
  for p in "${PACKS[@]}"; do
    setup_pack_paths "$p"
    if [ "$p" = "recommended" ]; then
      say "-- 将随包的模型（推荐包；清单解压后形态，排除 *.tar.bz2、sha256.txt、清单外文件、BlackHole pkg）：$MODELS_SRC → 包内 Contents/Resources/$MODELS_RES_DIR/"
      plan="$(stage_plan)" || { pre_fail "无法计算随包模型清单（见上方原因）。"; plan=""; }
      tot_n=0; tot_b=0
      while IFS="$(printf '\t')" read -r kind name src files overrides id; do
        [ -n "$name" ] || continue
        [ "$files" = "-" ] && files=""
        read -r n b <<<"$(stage_size_of "$kind" "$src" "$files" "$overrides")"
        tot_n=$((tot_n+n)); tot_b=$((tot_b+b))
        tag=""; [ "$kind" = "extract" ] && tag="（由 $(basename "$src") 解压）"
        note=""
        if [ -n "$files" ]; then
          note="（按清单 bundle_files 只取该目录 $(bundle_count "$files") 个文件"
          ex="$(bundle_excluded "$src" "$files")"
          [ -n "$ex" ] && note="${note}，剔除 ${ex}"
          note="${note}）"
        fi
        if [ -n "$overrides" ] && [ "$overrides" != "{}" ]; then
          note="${note}（替换 $(printf '%s' "$overrides" | jq -r 'keys | join("、")') 为清单指定版本）"
        fi
        say "  $(human_mb "$b")  $name$tag$note"
      done <<EOF
$plan
EOF
      say "  合计：$tot_n 个文件，约 $(human_mb "$tot_b")（估算，实际以暂存结果为准；暂存目录 ${MODELS_STAGE}）"
      say "  包标记：Contents/Resources/${PACK_MARKER_NAME}；暂存清单：Contents/Resources/${BUNDLE_MANIFEST_NAME}"
    else
      say "-- 最小包：不含 Contents/Resources/${MODELS_RES_DIR}，无 ${PACK_MARKER_NAME} 与 ${BUNDLE_MANIFEST_NAME}。"
    fi
    say "  产物：${PACK_DMG}"
    say "  覆盖配置（真实构建时写入临时 JSON 并经 --config 传入）：$(pack_overlay_json "$p" "$LICENSES_STAGE" "$MODELS_STAGE" "$MARKER_STAGE" "$MANIFEST_STAGE")"
    say ""
  done
  say "-- 将随包的许可文本（两包都带）：$LICENSES_SRC → 各包 staging → 包内 Contents/Resources/$LICENSES_RES_DIR/"
  for f in $LICENSE_FILES; do say "  $f"; done
  say "  ${NOTICES_FILE}（构建时由 scripts/gen-licenses.sh --notices 生成）"
  say ""
  say "-- 将执行的步骤（空跑，不执行）："
  say "  1) cd $ROOT && $BUILD_CMD   # 每包产物目录：$APP_GLOB/$APP_DISPLAY_NAME.app（构建前删除旧 bundle）"
  say "     构建后复核：推荐包按 bundle-manifest.json 双向校验模型载荷；最小包断言无 models/、无标记、无暂存清单"
  say "  2) plutil 复核 Info.plist：CFBundleIdentifier=${BUNDLE_ID}、NSMicrophoneUsageDescription、NSAudioCaptureUsageDescription、NSLocalNetworkUsageDescription、LSUIElement"
  say "  3) 由内到外逐个签名（不用 --deep）：Frameworks/Resources 内的 .dylib/.so/可执行文件 → Contents/MacOS 内可执行文件 → .app"
  say "     codesign --force --timestamp=none --entitlements $ENTITLEMENTS -s ${SIGN_ID:-<固定证书 SHA-1>} <路径>"
  say "  4) codesign --verify --deep --strict；打印并核对 DR（须含 identifier \"$BUNDLE_ID\" 与 certificate leaf = H\"<SHA-1>\"）"
  say "  5) hdiutil create -volname $APP_DISPLAY_NAME -srcfolder <dist/<pack>/stage> -ov -format UDZO <dist/<pack>/TongChuanXiang-<ver>-<pack>-<arch>.dmg>；shasum -a 256 > 同名 .sha256"
  [ "$INSTALL" = "1" ] && say "  6) ditto <app> \"/Applications/$APP_DISPLAY_NAME.app\"（app 运行中则拒绝）"
  [ "$PRE_FAIL" = "1" ] && say "" && say "空跑发现上面的预检问题；解决后再真实执行。" || say "空跑结束，预检全部通过。"
  exit 0
fi

# ---- 5. 构建（逐包；每包独立输出/暂存目录）
cd "$ROOT"
for p in "${PACKS[@]}"; do
  build_one_pack "$p"
done

# ---- 6. 安装（只允许单包；解析阶段已拒绝 --install + both）
if [ "$INSTALL" = "1" ]; then
  install_built_app
else
  for p in "${PACKS[@]}"; do
    say "未安装：${p} 包在 ${DIST}/${p}/（没加 --install）。手动安装：打开 dmg 把 $APP_DISPLAY_NAME 拖进 Applications；或重新运行本脚本加 --install。"
  done
fi
