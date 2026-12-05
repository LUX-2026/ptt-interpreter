#!/usr/bin/env bash
# 用法: bash scripts/build-dmg.sh [--lite|--full|--pack minimal|recommended] [--arch universal|aarch64|x86_64] [--adhoc] [--install] [--allow-e2e-stale] [--dry-run] [--help]
#
# 本机构建 → 固定自签证书签名 → 打 dmg（T-0022，个人自用；不做公证、不做分发）。
#   --lite      轻量包（默认）：不含模型；模型由应用首启备齐。避免误打 3GB 包。
#   --pack minimal|recommended  同 --lite|--full 的别名（双产物/文件名归工单 10）。
#   --full      完整包：按清单（spec/models-manifest.json 的 profiles.recommended 槽值）暂存模型的解压后形态到
#               .cache/bundle-staging/models（保留供复查，下次覆盖），随包进 Contents/Resources/models/
#               （运行期约定：<resource_dir>/models/<原目录结构>，见 spec/packaging.md）。
#               排除 *.tar.bz2、sha256.txt、清单外文件、BlackHole pkg。归档已有解压目录就用，否则用系统 tar 解压。
#               目录型模型可用清单字段 bundle_files（相对路径白名单）指定随包文件集：只暂存列出的文件，
#               归档/目录里的其它权重不进包（如 vits-vctk.int8.onnx 38MB，vctk.rs 从不加载）；不写则整目录随包。
#               bundle_overrides（文件名 → {urls,size_bytes,sha256}）在暂存时用清单指定的小文件替换同名文件
#               （如 VCTK 的 HF 版 lexicon.txt：3.5MB 换归档版 35MB），下载后校验 sha256，缓存在暂存根下
#               .override-cache（PTT_BUNDLE_OVERRIDE_CACHE 可覆盖）；--dry-run 只报体积、不下载。
#               构建前先跑 scripts/verify-models.sh，未通过即失败（缺模型 → 先 bash scripts/fetch-models.sh）。
#               资源经 tauri build --config 的临时 JSON（bundle.resources）叠加，不改 tauri.conf.json，lite 不受影响。
#               PTT_MODELS_MANIFEST / PTT_MODELS_DIR / PTT_BUNDLE_STAGING 可覆盖清单、模型源目录、暂存目录（仅供测试）。
#               包内 .so/.dylib/Mach-O 由下面“签名”步骤逐个签。
#   --allow-needs-review  （仅 --full，个人自用不分发构建）放行清单里 status=needs_review 的随包模型（许可/音质未评审）；缺省仍拒绝。
#               只放行 needs_review：needs_fetch 等其它非 verified 仍拒绝。放行时醒目列出被放行条目，并提示“仅限个人自用，不得对外分发”。
#               2026-11-06 用户裁定后，当前三项 TTS 模型已改为 verified，正常出包不需要此开关（保留供将来新增模型使用）。
#   --allow-yellow  （仅 --full）放行 scripts/packaging-readiness.sh 里除红项外的全部黄项（需用户操作/评审/批准的项）；缺省黄项拒绝（needs_review 黄项另有上面的专用开关；可选模型未装 optional_download 与 --adhoc 的 adhoc_signing 默认放行，不需此开关）。
#               --full 开头会跑 scripts/packaging-readiness.sh（只检查不补，--no-fix）：有红项一律拒绝，缺什么先跑 bash scripts/packaging-readiness.sh（它会补可补的）。
#   --stage-only 只做 --full 的暂存（含模型校验）然后退出：不构建、不签名，用于复查裁剪结果。须与 --full 同用。
#   --arch      目标架构，默认 universal（universal-apple-darwin；一次不成功时见 docs/pitfalls.md 第 9 条）。
#   --adhoc     没有固定证书时允许回落 ad-hoc 签名（每次构建授权都会失效；默认没有证书就失败，避免悄悄丢授权）。
#   --install   构建后把 .app 覆盖安装到 /Applications（app 正在运行时拒绝）。不带此参数只打印安装提示。
#   --allow-e2e-stale  （仅 --full）显式跳过 e2e 发布门禁（同提交 L1+L2 通过 + 24 小时内 L3 通过，见 tests/e2e/README.md）；跳过会醒目提示。
#               门禁引导期（从未有过真实 L3 记录）只警告不阻断；之后自动强制。--lite 不检查。所有构建结束后都会断言发布 .app 不含 e2e 钩子（scripts/check-e2e-hooks-absent.sh）。
#   --dry-run   只打印将执行的步骤，不构建、不签名、不写 dist/、不安装。
#   许可文本：assets/licenses/ 先复制到 staging，并在 staging 生成 third-party-notices.html，再整目录随包进
#              Contents/Resources/licenses/（轻量包与完整包都带）。同样经 tauri build --config 的临时 JSON
#              （bundle.resources）叠加；构建后核对每份许可正文与 notices 存在且非空。
# 产物：dist/TongChuanXiang.dmg 与 dist/TongChuanXiang.dmg.sha256（dist/ 已被 git 忽略）。
#   唯一产物就是 dist/TongChuanXiang.dmg（+ .sha256），文件名不带版本/架构（2026-11-25 用户裁定：只出一个 DMG）。
#   scripts/release.sh 只做门禁/校验/release-manifest.json/SBOM，不再生成第二个文件名（规范名已废除）。
# 规则（任务卡与 spec/packaging.md）：
#   - 固定证书：名称 TongChuanXiang Local Sign，签名时用它的 SHA-1（.secrets/signing/cert-sha1.txt 或环境变量
#     PTT_SIGN_SHA1）指定，避免同名证书歧义；两者都没有时回落到“钥匙串里唯一的同名证书”并把 SHA-1 记进 cert-sha1.txt；
#     证书由 scripts/make-signing-cert.sh 一次性创建。
#   - bundle id 永不改：构建前核对 tauri.conf.json 的 identifier 必须是 com.local.tongchuanxiang。
#   - Info.plist 必含 NSMicrophoneUsageDescription、NSAudioCaptureUsageDescription、NSLocalNetworkUsageDescription（构建后用 plutil 复核）。
#   - BlackHole 官方 pkg 不随 dmg：上游编译产物 All rights reserved，不得再分发。本脚本只做三态检测/引导，
#     绝不把 pkg 拷进产物，也不自动安装驱动（由首启向导引导到官方下载页）。
#   - 许可：assets/licenses/ 先复制到 staging，并在 staging 生成 third-party-notices.html（gen-licenses.sh --notices），
#     再整体作为 bundle.resources 打进 Contents/Resources/licenses/；产物内断言每份正文与 notices 非空、无 *.pkg。
#   - 签名由内到外逐个，不用 --deep；校验用 codesign --verify --deep --strict。
# 失败时按提示的“下一步”处理：缺证书 → make-signing-cert.sh --apply；缺 rust target → rustup target add（需联网）；
#   缺前端依赖 → pnpm -C apps/desktop install。环境变量 SHERPA_ONNX_ARCHIVE_DIR 会原样传给 cargo（离线缓存）。
# 安全：所有删除都带路径前缀护栏（只会删 dist/ 之下与 /Applications/<应用名>.app）；dmg 先写到 dist/ 下的临时文件，
#   成功后才改名覆盖旧 dmg（失败不会丢掉上一次的好包）；临时 stage 目录在退出（含失败/Ctrl-C）时自动清理；
#   --install 先复制到 /Applications 里的临时目录，再用 atomic_replace_dir 替换旧 app：旧版先改名为 .old.<pid>，
#   新版就位失败则改名放回，成功后才删 .old（避免 ditto 合并出混合旧文件的签名包，也不会出现 /Applications 里两版都没有）。
# 退出码：0 成功（含 --dry-run 只打印计划）；1 失败；2 用法错误。产物目录读取 CARGO_TARGET_DIR（未设则 $ROOT/target；相对路径按仓库根解析）。
#   --full 另有清单状态门禁：随包模型 status 非 verified 即拒绝打包（B136）。
# 兼容 macOS 自带 bash 3.2。
set -euo pipefail
# shellcheck source=lib/signing-common.sh
. "$(dirname "$0")/lib/signing-common.sh"
# shellcheck source=lib/model-plan.sh
. "$(dirname "$0")/lib/model-plan.sh"

ARCH="universal"
PROFILE="recommended"   # 完整包随包成员：profiles.recommended（spec §9.1）
ADHOC=0
INSTALL=0
DRY_RUN=0
PACK="lite"
PACK_SET=0
STAGE_ONLY=0
ALLOW_NR=0
ALLOW_YELLOW=0
ALLOW_E2E_STALE=0
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --allow-needs-review) ALLOW_NR=1 ;;
    --allow-yellow) ALLOW_YELLOW=1 ;;
    --allow-e2e-stale) ALLOW_E2E_STALE=1 ;;
    --arch) shift; [ $# -gt 0 ] || usage_err "--arch 需要参数"; ARCH="$1" ;;
    --adhoc) ADHOC=1 ;;
    --install) INSTALL=1 ;;
    --dry-run) DRY_RUN=1 ;;
    --stage-only) STAGE_ONLY=1 ;;
    --full|--lite)
      want="${1#--}"
      if [ "$PACK_SET" = "1" ] && [ "$PACK" != "$want" ]; then usage_err "--full 与 --lite 只能二选一"; fi
      PACK="$want"; PACK_SET=1 ;;
    # 工单 07 先加别名；双产物与文件名重命名归工单 10 接管。
    --pack)
      shift; [ $# -gt 0 ] || usage_err "--pack 需要 minimal 或 recommended"
      case "$1" in
        minimal) want=lite ;;
        recommended) want=full ;;
        *) usage_err "--pack 只能是 minimal 或 recommended（双产物归 #10）" ;;
      esac
      if [ "$PACK_SET" = "1" ] && [ "$PACK" != "$want" ]; then usage_err "--pack 与 --full/--lite 只能二选一"; fi
      PACK="$want"; PACK_SET=1 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
if [ "$STAGE_ONLY" = "1" ] && [ "$PACK" != "full" ]; then usage_err "--stage-only 须与 --full 同用"; fi
if { [ "$ALLOW_NR" = "1" ] || [ "$ALLOW_YELLOW" = "1" ]; } && [ "$PACK" != "full" ]; then usage_err "--allow-needs-review / --allow-yellow 须与 --full 同用"; fi

case "$ARCH" in
  universal) TRIPLE="universal-apple-darwin" ;;
  aarch64) TRIPLE="aarch64-apple-darwin" ;;
  x86_64) TRIPLE="x86_64-apple-darwin" ;;
  *) usage_err "--arch 只能是 universal、aarch64、x86_64。" ;;
esac

TAURI_DIR="$ROOT/apps/desktop/src-tauri"
DIST="$ROOT/dist"
STAGE="$DIST/stage"
DMG="$DIST/TongChuanXiang.dmg"
ENTITLEMENTS="$TAURI_DIR/Entitlements.plist"
MODELS_SRC="${PTT_MODELS_DIR:-$ROOT/.cache/models}"            # 完整包随包的模型目录（原样）
MODELS_MANIFEST="${PTT_MODELS_MANIFEST:-$ROOT/spec/models-manifest.json}"
MODEL_PLAN_MANIFEST="$MODELS_MANIFEST"   # 计划展开与状态门禁读同一份清单
MODELS_RES_DIR="models"                                        # 包内 Contents/Resources/models/
STAGE_ROOT="${PTT_BUNDLE_STAGING:-$ROOT/.cache/bundle-staging}" # 完整包暂存根（.cache/ 被 git 忽略）
MODELS_STAGE="$STAGE_ROOT/$MODELS_RES_DIR"                     # 实际随包的目录（暂存结果）
OVERRIDE_CACHE="${PTT_BUNDLE_OVERRIDE_CACHE:-$STAGE_ROOT/.override-cache}" # bundle_overrides 的本地校验缓存
MODELS_FILES=0
LICENSES_SRC="$ROOT/assets/licenses"                           # 仓库内许可正文源
LICENSES_STAGE="$STAGE_ROOT/licenses"                          # 构建时复制并生成 notices 的 staging
LICENSES_DIR="$LICENSES_STAGE"                                 # bundle.resources 实际指向
LICENSES_RES_DIR="licenses"                                    # 包内 Contents/Resources/licenses/
LICENSE_FILES="Apache-2.0.txt Silero-MIT.txt FunASR-Model-License-1.1.txt VCTK-CC-BY-4.0.txt MeloTTS-MIT.txt README.md"
NOTICES_FILE="third-party-notices.html"

# 预检失败：真实执行时终止；空跑时只提示并继续，让计划能完整打印。
PRE_FAIL=0
pre_fail() { if [ "$DRY_RUN" = "1" ]; then warn "（空跑）$*"; PRE_FAIL=1; else die "$*"; fi; }

# ---- 完整包暂存（--full）：成员 = 清单 profiles.recommended 的槽值（不含 driver）的解压后形态
# 计划行 "copy|extract<TAB>包内名<TAB>源路径<TAB>白名单<TAB>替换JSON<TAB>id"：
#   白名单 = 清单 bundle_files（逗号分隔，空=整个目录/归档）；替换JSON = 清单 bundle_overrides（空={}）。
# copy 源可以是文件或已有解压目录；extract 只有压缩包时解压。
# 成员选择只走 scripts/lib/model-plan.sh（jq 字面量展开），不在这里按 delivery/core/purpose 过滤。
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
stage_models_real() {
  local plan kind name src files overrides id
  plan="$(stage_plan)" || die "无法暂存完整包的模型（见上方原因）。下一步：bash scripts/fetch-models.sh，或改用 --lite。"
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

say "== 本机构建（目标 ${TRIPLE}）$( [ "$DRY_RUN" = "1" ] && printf '：空跑，不做任何改动' ) =="
if [ "$PACK" = "full" ]; then say "包类型：完整包（--full，模型随包）"; else say "包类型：轻量包（--lite，不含模型）"; fi

# ---- 1. 预检（只读）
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

# 完整包：模型目录须存在且通过 verify-models（只读校验，不联网；未通过的模型不随包）
MODELS_FILES=0
if [ "$PACK" = "full" ]; then
  if [ ! -d "$MODELS_SRC" ]; then
    pre_fail "完整包需要模型目录 ${MODELS_SRC}，但它不存在。下一步：bash scripts/fetch-models.sh 下载，或改用 --lite 轻量包。"
  else
    vrc=0
    vout="$(MODELS_DIR="$MODELS_SRC" MANIFEST="$MODELS_MANIFEST" with_timeout 900 bash "$ROOT/scripts/verify-models.sh" --profile "$PROFILE" 2>&1)" || vrc=$?
    if [ "$vrc" != "0" ]; then
      printf '%s\n' "$vout" | tail -n 20 >&2
      pre_fail "模型未通过校验（verify-models 退出码 ${vrc}），完整包不打。下一步：bash scripts/fetch-models.sh（补缺、重下不符项）后重试，或改用 --lite。"
    else
      say "模型校验通过（verify-models）。"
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
      pre_fail "随包模型存在 status≠verified 的条目：${unverified}，完整包拒绝打包（--allow-needs-review 也不放行这些）。下一步：核对 spec/models-manifest.json 对应条目（确认后改为 verified），或改用 --lite。"
    fi
    if [ -n "$needs_review_ids" ]; then
      if [ "$ALLOW_NR" = "1" ]; then
        warn "=================================================================="
        warn "已用 --allow-needs-review 放行下列“许可/音质未评审”的随包模型：$needs_review_ids"
        warn "仅限个人自用，不得对外分发这个安装包。评审通过后把清单 status 改为 verified 即可去掉此开关。"
        warn "=================================================================="
      else
        pre_fail "随包模型存在 status=needs_review（许可/音质待评审）的条目：${needs_review_ids}，完整包拒绝打包。下一步：评审后改清单 status 为 verified；个人自用不分发构建可加 --allow-needs-review。"
      fi
    fi
    # e2e 发布门禁（tests/e2e/README.md）：同提交 L1+L2 通过 + 24 小时内 L3 通过；引导期（从未有过真实 L3 记录）只警告；--allow-e2e-stale 显式跳过。
    if [ "$STAGE_ONLY" != "1" ]; then
      if [ "$ALLOW_E2E_STALE" = "1" ]; then
        warn "已用 --allow-e2e-stale 跳过 e2e 发布门禁：本次完整包没有“同提交 L1+L2 + 24 小时内 L3 通过”的证据。"
      else
        grc=0; gout="$(PYTHONPATH="$ROOT/tests/e2e" python3 -m ptt_e2e.gate 2>&1)" || grc=$?
        if [ "$grc" != "0" ]; then
          printf '%s\n' "$gout" >&2
          pre_fail "e2e 发布门禁未通过。下一步：bash scripts/e2e.sh（全量；L3 缺授权先看 bash scripts/e2e-doctor.sh）；确需跳过加 --allow-e2e-stale。"
        else
          printf '%s\n' "$gout" | sed 's/^/  /' >&2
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
      # optional_download：可选模型未装（Kokoro/asr_stream/BlackHole pkg），完整包不随 optional，应用内按需下载，默认放行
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
        else printf '%s\n' "$r_list_red" >&2; pre_fail "打包就绪总检有 $r_red 个红项，完整包拒绝打包。下一步：bash scripts/packaging-readiness.sh（会补可补的资源），按“谁来做”处理其余。"; fi
      fi
      if [ "$r_block" != "0" ]; then
        if [ "$DRY_RUN" = "1" ]; then pre_fail "打包就绪总检有 $r_block 个未放行的黄项（详见 bash scripts/packaging-readiness.sh；放行见 --allow-needs-review / --allow-yellow）。"
        else printf '%s\n' "$r_block_list" >&2; pre_fail "打包就绪总检有 $r_block 个未放行的黄项（需用户操作/评审/批准）。下一步：处理它们，或明知如此时加 --allow-yellow（needs_review 项用 --allow-needs-review）。"; fi
      fi
      if [ "$r_red" = "0" ] && [ "$r_block" = "0" ] && [ "$STAGE_ONLY" = "0" ]; then say "打包就绪总检通过（scripts/packaging-readiness.sh）。"; fi
    fi
  fi
  if [ "$STAGE_ONLY" = "1" ] && [ "$DRY_RUN" = "0" ]; then
    stage_models_real
    say "--stage-only：只暂存模型，不构建、不签名。"
    exit 0
  fi
fi

# 签名身份：固定证书 SHA-1（顺序：PTT_SIGN_SHA1 → cert-sha1.txt 首行 → 钥匙串里唯一的同名证书，与 packaging-readiness.sh 一致）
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

# BlackHole 官方 pkg 不随 dmg（上游 All rights reserved，不得再分发）；构建产物断言无 *.pkg。

# 这些步骤的实际命令
# 产物目录：读 CARGO_TARGET_DIR（B137）；相对路径按仓库根解析
CARGO_OUT="${CARGO_TARGET_DIR:-$ROOT/target}"
case "$CARGO_OUT" in /*) ;; *) CARGO_OUT="$ROOT/$CARGO_OUT" ;; esac
APP_GLOB="$CARGO_OUT/$TRIPLE/release/bundle/macos"
BUILD_CMD="pnpm -C apps/desktop tauri build --target $TRIPLE --bundles app"
# 覆盖配置（bundle.resources）：许可文本两种包都带；完整包再加模型目录。不改 tauri.conf.json。
OVERLAY_JSON="$(jq -cn --arg ls "$LICENSES_DIR/" --arg ld "$LICENSES_RES_DIR/" \
  --arg ms "${MODELS_STAGE:-}/" --arg md "$MODELS_RES_DIR/" --arg pack "$PACK" \
  '{bundle: {resources: (if $pack == "full" then {($ms): $md, ($ls): $ld} else {($ls): $ld} end)}}')"
BUILD_CMD="$BUILD_CMD --config <临时覆盖文件（空跑不写）>"

if [ "$DRY_RUN" = "1" ]; then
  say ""
  if [ "$PACK" = "full" ]; then
    say "-- 将随包的模型（完整包；清单解压后形态，排除 *.tar.bz2、sha256.txt、清单外文件、BlackHole pkg）：$MODELS_SRC → 包内 Contents/Resources/$MODELS_RES_DIR/"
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
    say ""
  fi
  say "-- 将随包的许可文本（轻量包与完整包都带）：$LICENSES_SRC → staging $LICENSES_STAGE → 包内 Contents/Resources/$LICENSES_RES_DIR/"
  for f in $LICENSE_FILES; do say "  $f"; done
  say "  ${NOTICES_FILE}（构建时由 scripts/gen-licenses.sh --notices 生成）"
  say ""
  say "-- 将执行的步骤（空跑，不执行）："
  say "  1) cd $ROOT && $BUILD_CMD   # 产物目录：$APP_GLOB/$APP_DISPLAY_NAME.app"
  say "     覆盖配置（真实构建时写入临时 JSON 并经 --config 传入）：$OVERLAY_JSON"
  say "     构建后复核产物 Contents/Resources/${LICENSES_RES_DIR}/ 下每份许可文本与 ${NOTICES_FILE} 存在且非空"
  say "  2) plutil 复核 Info.plist：CFBundleIdentifier=${BUNDLE_ID}、NSMicrophoneUsageDescription、NSAudioCaptureUsageDescription、NSLocalNetworkUsageDescription、LSUIElement"
  say "  3) 由内到外逐个签名（不用 --deep）：Frameworks/Resources 内的 .dylib/.so/可执行文件 → Contents/MacOS 内可执行文件 → .app"
  say "     codesign --force --timestamp=none --entitlements $ENTITLEMENTS -s ${SIGN_ID:-<固定证书 SHA-1>} <路径>"
  say "  4) codesign --verify --deep --strict；打印并核对 DR（须含 identifier \"$BUNDLE_ID\" 与 certificate leaf = H\"<SHA-1>\"）"
  say "  5) hdiutil create -volname $APP_DISPLAY_NAME -srcfolder $STAGE -ov -format UDZO ${DMG}；shasum -a 256 > $DMG.sha256"
  [ "$INSTALL" = "1" ] && say "  6) ditto <app> \"/Applications/$APP_DISPLAY_NAME.app\"（app 运行中则拒绝）"
  [ "$PRE_FAIL" = "1" ] && say "" && say "空跑发现上面的预检问题；解决后再真实执行。" || say "空跑结束，预检全部通过。"
  exit 0
fi

# ---- 2. 构建
cd "$ROOT"
if [ "$PACK" = "full" ]; then stage_models_real; fi
stage_licenses_real
make_tmp_file OVERLAY_FILE   # 临时覆盖配置：退出（含失败/Ctrl-C）时由 common.sh 自动清理
printf '%s\n' "$OVERLAY_JSON" > "$OVERLAY_FILE"
say "-- 构建系统翻译 helper（Apple Translation 独立可执行）"
bash "$ROOT/scripts/build-system-mt-helper.sh" "$TRIPLE" || die "系统翻译 helper 编译失败（需要 Xcode Command Line Tools 的 swiftc）。"
say "-- 构建（覆盖配置 ${OVERLAY_FILE}；许可文本随包）"
pnpm -C apps/desktop tauri build --target "$TRIPLE" --bundles app --config "$OVERLAY_FILE"
APP="$APP_GLOB/$APP_DISPLAY_NAME.app"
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
if [ "$PACK" = "full" ]; then
  RES="$APP/Contents/Resources/$MODELS_RES_DIR"
  [ -d "$RES" ] || die "完整包缺少 Contents/Resources/${MODELS_RES_DIR}：bundle.resources 覆盖未生效？检查 tauri 版本与临时覆盖配置。"
  got_files="$(find "$RES" -type f | wc -l | tr -d ' ')"
  [ "$got_files" = "$MODELS_FILES" ] || die "随包模型文件数 $got_files 与源目录 $MODELS_FILES 不符，产物不可用。"
  say "随包模型：$got_files 个文件，$(du -sh "$RES" | cut -f1)"
fi

# 随包许可文本与 notices：Contents/Resources/licenses/ 下每份都必须存在且非空（bundle.resources 覆盖未生效会在这里暴露）
LIC_RES="$APP/Contents/Resources/$LICENSES_RES_DIR"
for f in $LICENSE_FILES "$NOTICES_FILE"; do
  [ -s "$LIC_RES/$f" ] || die "产物缺少随包许可文件 Contents/Resources/${LICENSES_RES_DIR}/${f}：检查 bundle.resources 覆盖配置与 notices 生成步骤。"
done
say "随包许可文本：$(find "$LIC_RES" -type f | wc -l | tr -d ' ') 个文件（Contents/Resources/${LICENSES_RES_DIR}/，含 ${NOTICES_FILE}）"
# 验收 15：产物不得夹带 BlackHole 官方 pkg 或其它第三方安装包。
if [ -n "$(find "$APP" -iname '*.pkg' -print -quit)" ]; then
  die "产物内出现第三方安装包（*.pkg）；BlackHole 官方 pkg 不得再分发，检查 build-dmg staging 与 bundle.resources。"
fi

# 发布产物不得含 e2e 测试钩子（N-971；--features e2e-hooks 只用于 scripts/e2e-setup.sh 的测试构建）
bash "$ROOT/scripts/check-e2e-hooks-absent.sh" "$APP" || die "发布产物含 e2e 钩子，拒绝继续。"

# ---- 3. 复核 Info.plist
PLIST="$APP/Contents/Info.plist"
plist_get() { plutil -extract "$1" raw -o - "$PLIST" 2>/dev/null || true; }
[ "$(plist_get CFBundleIdentifier)" = "$BUNDLE_ID" ] || die "产物 CFBundleIdentifier 不是 ${BUNDLE_ID}。"
[ -n "$(plist_get NSMicrophoneUsageDescription)" ] || die "产物 Info.plist 缺 NSMicrophoneUsageDescription（检查 src-tauri/Info.plist 是否被合并）。"
[ -n "$(plist_get NSAudioCaptureUsageDescription)" ] || die "产物 Info.plist 缺 NSAudioCaptureUsageDescription。"
[ -n "$(plist_get NSLocalNetworkUsageDescription)" ] || die "产物 Info.plist 缺 NSLocalNetworkUsageDescription（同网络看字幕，ADR-0022）。"
[ "$(plist_get LSUIElement)" = "true" ] || warn "产物 LSUIElement 不是 true（菜单栏常驻应用应为 true）。"

# ---- 4. 签名：由内到外逐个，不用 --deep
sign_one() { codesign --force --timestamp=none --entitlements "$ENTITLEMENTS" -s "$SIGN_ID" "$1"; }
MAIN_EXEC="$APP/Contents/MacOS/$(plist_get CFBundleExecutable)"
say "-- 签名（由内到外）"
# 嵌套 Mach-O 并行签（lib/signing-common.sh；PTT_SIGN_JOBS 可调并发），失败汇总后整体退出非 0
sign_nested_parallel "$APP" "$MAIN_EXEC" "$ENTITLEMENTS" "$SIGN_ID" || die "嵌套 Mach-O 签名失败，已中止（见上面的文件清单）。"
say "  签主可执行文件 $MAIN_EXEC"
sign_one "$MAIN_EXEC"
say "  签 $APP"
sign_one "$APP"

# ---- 5. 校验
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

# ---- 6. dmg
mkdir -p "$DIST"
# stage 与临时 dmg 都在 dist/ 之下；退出（含失败/Ctrl-C）时由 common.sh 的清理逻辑删除
safe_rm_rf "$STAGE" "$DIST" || die "拒绝清理 $STAGE"
mkdir -p "$STAGE"
register_cleanup "$STAGE" "$DIST"
TMP_DMG="$DIST/.TongChuanXiang.tmp.$$.dmg"
register_cleanup "$TMP_DMG" "$DIST"
ditto "$APP" "$STAGE/$APP_DISPLAY_NAME.app"
ln -s /Applications "$STAGE/Applications"
if [ -n "$(find "$STAGE" -iname '*.pkg' -print -quit)" ]; then
  die "DMG staging 出现第三方安装包（*.pkg）；BlackHole 官方 pkg 不得再分发。"
fi
hdiutil create -volname "$APP_DISPLAY_NAME" -srcfolder "$STAGE" -ov -format UDZO "$TMP_DMG" >/dev/null \
  || die "hdiutil 打 dmg 失败（磁盘空间不足？）。上一次的 $DMG 未被改动。"
[ -s "$TMP_DMG" ] || die "生成的 dmg 为空。上一次的 $DMG 未被改动。"
mv -f "$TMP_DMG" "$DMG"
( cd "$DIST" && shasum -a 256 "$(basename "$DMG")" > "$(basename "$DMG").sha256" )
say "DMG：${DMG}（$(du -h "$DMG" | cut -f1)）"
cat "$DMG.sha256"

# ---- 7. 安装
if [ "$INSTALL" = "1" ]; then
  if pgrep -x "$(plist_get CFBundleExecutable)" >/dev/null 2>&1; then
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
else
  say "未安装（没加 --install）。手动安装：打开 dmg 把 $APP_DISPLAY_NAME 拖进 Applications；或重新运行本脚本加 --install。"
fi
