#!/usr/bin/env bash
# 用法: bash scripts/release.sh [--pack minimal|recommended|both] [--arch universal|aarch64|x86_64] [--e2e-ci-evidence <dir>] [--allow-real-device-missing] [--allow-e2e-unverified] [--dry-run] [--help]
#
# 一条命令完成「门禁 → 构建 → 产物校验 → 元数据」。本脚本只编排，构建/签名/打 dmg 全部交给
# scripts/build-dmg.sh（不重写其逻辑；--pack/--arch/--dry-run 原样透传）。
#   --pack      推荐包 recommended（模型随包）、最小包 minimal（不含模型）或 both（两包，默认 minimal）。
#               --full/--lite 是兼容别名（= recommended/minimal）。--pack both 一次门禁后串行构建两包。
#   --arch      目标架构，默认 universal；只影响构建目标，不写入产物名以外的元数据。
#   --dry-run   只打印门禁、构建计划与发布清单预览，不跑门禁、不构建、不写 dist/；退出 0。
#   --e2e-ci-evidence <dir>  透传 build-dmg.sh：用同一提交的 CI 证据（l1/report-l1.json、ci/junit.xml、
#              realtime/junit.xml）重算 L1/L2，不读构建机上的旧报告。
#   --allow-real-device-missing  透传 build-dmg.sh：真机层（L3）没有证据时默认失败，加此开关才放行并警告。
#   --allow-e2e-unverified  透传 build-dmg.sh：唯一跳过计算证据（L1/L2）门禁的开关，非默认。
#
# 门禁（真实构建前必须全过）：
#   1) bash scripts/packaging-readiness.sh --no-fix --arch <arch> 退出码必须为 0；
#   2) 同提交的 L1+L2 报告必须存在且无 FAIL/ERROR（沿用 build-dmg.sh 的发布门禁口径：
#      tests/e2e/ptt_e2e/gate.py --l12-only，读 .cache/e2e/*/report.json）。
#   --pack both 的门禁只跑一次，构建由 build-dmg.sh 串行完成。
#
# 构建后校验（每包独立，任一不通过即退出非 0）：
#   - scripts/verify-dmg.sh 挂载 DMG：卷内恰一个 .app；卷根有 /Applications 快捷方式与非空《首次打开.txt》
#     （与 assets/首次打开.txt 逐字一致）；许可文本与 third-party-notices.html 非空；
#     Info.plist 版本一致；卷内无 *.pkg；推荐包按 bundle-manifest.json 逐文件校验路径/字节/sha256，
#     最小包断言无 models/、无 model-pack.json、无 bundle-manifest.json。
#
# 版本号（不修改任何版本文件；版本文件由发布车道 A 负责）：
#   $PTT_RELEASE_VERSION → HEAD 上的精确 git tag（去掉前导 v）→ tauri.conf.json 的 version。
#   因此正式发布请先在 HEAD 打 tag；无 tag 时回落到 tauri.conf.json 并在输出里注明来源。
#   build-dmg.sh 用同一个版本号命名产物（透传 PTT_RELEASE_VERSION）。
#
# 产物（每包一个 DMG；--pack both 共四份文件）：
#   - dist/<pack>/TongChuanXiang-<ver>-<pack>-<arch>.dmg 与同名 .sha256；
#   - dist/release-manifest.json：version、git sha、built_at、arch、model_pack_mode、
#     model_packs[]（每包 pack + dmg 文件名/字节/sha256 + .sha256 文件名/字节/sha256）、
#     artifacts[]（全部产物）、licenses[]、SBOM 路径。
#   - dist/sbom/cargo.spdx.json（cargo metadata）与 dist/sbom/npm.spdx.json（pnpm licenses list --json，
#     等价 license-checker；不新增依赖）。dist/ 被 git 忽略，SBOM 不入库。
#
# 可复现：设置 SOURCE_DATE_EPOCH（整数秒）时注入构建环境，并用作 manifest 的 built_at（ISO8601 UTC）。
#   说明：build-dmg.sh 内的 ditto/hdiutil 是否完全尊重该变量取决于系统工具，manifest 时间戳本身可复现。
#
# 退出码：0 成功（含 --dry-run）；1 门禁/构建/校验/元数据失败；2 用法错误。
# 兼容 macOS 自带 bash 3.2。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
enter_root

PACK="minimal"
PACK_SET=0
ARCH="universal"
DRY_RUN=0
ALLOW_E2E_UNVERIFIED=0
ALLOW_REAL_DEVICE_MISSING=0
E2E_CI_EVIDENCE=""
set_pack_mode() { # <minimal|recommended> <旗标名>
  if [ "$PACK_SET" = "1" ] && [ "$PACK" != "$1" ]; then
    usage_err "--pack / --full / --lite 只能指定一种包（当前 ${PACK}，又给了 $2）"
  fi
  PACK="$1"; PACK_SET=1
}
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --dry-run) DRY_RUN=1 ;;
    --allow-e2e-unverified) ALLOW_E2E_UNVERIFIED=1 ;;
    --allow-real-device-missing) ALLOW_REAL_DEVICE_MISSING=1 ;;
    --e2e-ci-evidence) shift; [ $# -gt 0 ] || usage_err "--e2e-ci-evidence 需要参数"; E2E_CI_EVIDENCE="$1" ;;
    --e2e-ci-evidence=*) E2E_CI_EVIDENCE="${1#--e2e-ci-evidence=}" ;;
    --arch) shift; [ $# -gt 0 ] || usage_err "--arch 需要参数"; ARCH="$1" ;;
    --pack) shift; [ $# -gt 0 ] || usage_err "--pack 需要参数（minimal|recommended|both）"; set_pack_mode "$1" "--pack" ;;
    --pack=*) set_pack_mode "${1#--pack=}" "--pack" ;;
    --full) set_pack_mode recommended "--full" ;;
    --lite) set_pack_mode minimal "--lite" ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
PACKS=()
case "$PACK" in
  minimal|recommended) PACKS=("$PACK") ;;
  both) PACKS=(minimal recommended) ;;
  *) usage_err "--pack 只能是 minimal、recommended、both（收到 ${PACK}）" ;;
esac
case "$ARCH" in
  universal|aarch64|x86_64) ;;
  *) usage_err "--arch 只能是 universal、aarch64、x86_64。" ;;
esac
BUILD_ARGS=(--pack "$PACK" --arch "$ARCH")
EXTRA_DISPLAY=""
[ -n "$E2E_CI_EVIDENCE" ] && { BUILD_ARGS+=(--e2e-ci-evidence "$E2E_CI_EVIDENCE"); EXTRA_DISPLAY+=" --e2e-ci-evidence $E2E_CI_EVIDENCE"; }
[ "$ALLOW_REAL_DEVICE_MISSING" = "1" ] && { BUILD_ARGS+=(--allow-real-device-missing); EXTRA_DISPLAY+=" --allow-real-device-missing"; }
[ "$ALLOW_E2E_UNVERIFIED" = "1" ] && { BUILD_ARGS+=(--allow-e2e-unverified); EXTRA_DISPLAY+=" --allow-e2e-unverified"; }

need_cmd jq "brew install jq"
need_cmd shasum
need_cmd hdiutil

DIST="${PTT_RELEASE_DIST:-$PTT_ROOT/dist}"

# ---- 版本 / 提交 / 时间戳
VERSION="${PTT_RELEASE_VERSION:-}"
VERSION_SRC="PTT_RELEASE_VERSION"
if [ -z "$VERSION" ]; then
  if tag="$(git -C "$PTT_ROOT" describe --tags --exact-match HEAD 2>/dev/null)"; then
    VERSION="${tag#v}"; VERSION_SRC="git tag ${tag}（HEAD）"
  else
    VERSION="$(jq -r '.version // empty' "$PTT_ROOT/apps/desktop/src-tauri/tauri.conf.json" 2>/dev/null || true)"
    VERSION_SRC="tauri.conf.json（HEAD 无精确 tag）"
  fi
fi
[ -n "$VERSION" ] || die "无法确定版本号。下一步：在 HEAD 打 tag，或设 PTT_RELEASE_VERSION=<版本>。"
case "$VERSION" in
  *[!0-9A-Za-z._-]*) die "版本号含非法字符（只允许字母数字 . _ -）：${VERSION}。下一步：修正 tag 或 PTT_RELEASE_VERSION。" ;;
esac
GIT_SHA="$(git -C "$PTT_ROOT" rev-parse HEAD 2>/dev/null || echo unknown)"
pack_dmg_path() { printf '%s/%s/TongChuanXiang-%s-%s-%s.dmg\n' "$DIST" "$1" "$VERSION" "$1" "$ARCH"; }

if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
  case "$SOURCE_DATE_EPOCH" in
    ''|*[!0-9]*) usage_err "SOURCE_DATE_EPOCH 必须是整数秒：${SOURCE_DATE_EPOCH}" ;;
  esac
  BUILT_AT="$(date -u -r "$SOURCE_DATE_EPOCH" '+%Y-%m-%dT%H:%M:%SZ')" || die "无法用 SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH} 计算 built_at。"
else
  BUILT_AT="$(date -u '+%Y-%m-%dT%H:%M:%SZ')"
fi

# 随包许可文本：assets/licenses/ 下的文件（build-dmg.sh 预检与产物校验用同一份目录）
LICENSES=()
for f in "$PTT_ROOT/assets/licenses"/*; do
  [ -f "$f" ] || continue
  case "$(basename "$f")" in .*) continue ;; esac
  LICENSES+=("$(basename "$f")")
done
[ "${#LICENSES[@]}" -gt 0 ] || die "assets/licenses/ 下没有许可文本。下一步：从仓库恢复该目录。"
[[ " ${LICENSES[*]} " == *" README.md "* ]] || warn "assets/licenses/ 下没有 README.md（来源说明）；build-dmg.sh 要求许可正文齐全并生成 third-party-notices.html。"

file_bytes() { stat -f %z "$1" 2>/dev/null || echo 0; }
sha256_of() { shasum -a 256 "$1" | awk '{print $1}'; }
pack_list_display() { local IFS=/; printf '%s' "${PACKS[*]}"; }

say "== 发布（$(pack_list_display) 包，架构 ${ARCH}）$( [ "$DRY_RUN" = "1" ] && printf '：空跑，不做任何改动' ) =="
say "  版本：${VERSION}（来源：${VERSION_SRC}）"
say "  提交：${GIT_SHA}"
say "  构建时间：${BUILT_AT}$( [ -n "${SOURCE_DATE_EPOCH:-}" ] && printf '（SOURCE_DATE_EPOCH=%s）' "$SOURCE_DATE_EPOCH" )"

if [ "$DRY_RUN" = "1" ]; then
  say ""
  say "-- 门禁（空跑不执行，真实构建前必须全过一次）："
  say "  1) bash scripts/packaging-readiness.sh --no-fix --arch ${ARCH}（退出码须为 0）"
  if [ -n "$E2E_CI_EVIDENCE" ]; then
    say "  2) L1+L2 由 build-dmg.sh --e2e-ci-evidence ${E2E_CI_EVIDENCE} 用同一提交的 CI 产物重算"
  elif [ "$ALLOW_E2E_UNVERIFIED" = "1" ]; then
    say "  2) L1+L2 由 --allow-e2e-unverified 显式跳过（真机层仍检查）"
  else
    say "  2) PYTHONPATH=tests/e2e python3 -m ptt_e2e.gate --l12-only（同提交 L1+L2 报告存在且无 FAIL/ERROR）"
  fi
  say ""
  say "-- 构建（透传 build-dmg.sh）："
  say "  PTT_RELEASE_VERSION=${VERSION} bash scripts/build-dmg.sh --pack ${PACK} --arch ${ARCH}${EXTRA_DISPLAY} --dry-run"
  say ""
  PTT_RELEASE_VERSION="$VERSION" PTT_DIST_DIR="$DIST" bash "$PTT_ROOT/scripts/build-dmg.sh" "${BUILD_ARGS[@]}" --dry-run

  # 发布清单预览（空跑不写盘）：产物字节数/sha256 在真实构建后才有值，这里给 null。
  artifacts_json='[]'
  model_packs_json='[]'
  for p in "${PACKS[@]}"; do
    name="$(basename "$(pack_dmg_path "$p")")"
    artifacts_json="$(printf '%s' "$artifacts_json" | jq --arg n "$name" '. + [{name: $n, bytes: null, sha256: null}, {name: ($n + ".sha256"), bytes: null, sha256: null}]')"
    model_packs_json="$(printf '%s' "$model_packs_json" | jq --arg p "$p" --arg n "$name" \
      '. + [{pack: $p, dmg: {name: $n, bytes: null, sha256: null}, sha256_file: {name: ($n + ".sha256"), bytes: null, sha256: null}}]')"
  done
  licenses_json="$(printf '%s\n' "${LICENSES[@]}" | jq -R -s 'split("\n") | map(select(length>0))')"
  sbom_json='["sbom/cargo.spdx.json","sbom/npm.spdx.json"]'
  manifest_json="$(jq -n \
    --arg version "$VERSION" --arg git_sha "$GIT_SHA" --arg built_at "$BUILT_AT" \
    --arg arch "$ARCH" --arg model_pack_mode "$PACK" \
    --argjson artifacts "$artifacts_json" --argjson model_packs "$model_packs_json" \
    --argjson licenses "$licenses_json" --argjson sbom "$sbom_json" \
    '{version: $version, git_sha: $git_sha, built_at: $built_at, arch: $arch,
      model_pack_mode: $model_pack_mode, model_packs: $model_packs, artifacts: $artifacts,
      licenses: $licenses, sbom: $sbom}')"
  say ""
  say "-- 发布清单预览（空跑不写 dist/release-manifest.json）："
  say "--- release-manifest.json ---"
  printf '%s\n' "$manifest_json"
  say "--- 结束 ---"
  say ""
  say "空跑结束：门禁与构建均未执行。"
  exit 0
fi

# ---- 1. 门禁：打包就绪总检（只检查不补）
say ""
say "-- 门禁 1/2：打包就绪总检（scripts/packaging-readiness.sh --no-fix --arch ${ARCH}）"
if ! bash "$PTT_ROOT/scripts/packaging-readiness.sh" --no-fix --arch "$ARCH"; then
  die "打包就绪总检未通过（须退出 0）。下一步：bash scripts/packaging-readiness.sh（会补可补的资源），按“谁来做”处理其余后重试。"
fi
say "  打包就绪总检通过。"

# ---- 2. 门禁：同提交 L1+L2（与 build-dmg.sh 同一份 gate.py 口径）
if [ -n "$E2E_CI_EVIDENCE" ]; then
  # 证据来自 CI 时，本地 .cache/e2e 里可能本来就没有报告；判据由 build-dmg.sh 用同一份 gate.py 重算，
  # 而且比这里的 --l12-only 更严（sha 绑定、PASS 下限、必需用例）。
  say "-- 门禁 2/2：L1+L2 判据交给 build-dmg.sh --e2e-ci-evidence 重算（本机旧报告不参与）"
elif [ "$ALLOW_E2E_UNVERIFIED" = "1" ]; then
  say "-- 门禁 2/2：L1+L2 已由 --allow-e2e-unverified 显式跳过（真机层仍由 build-dmg.sh 检查）"
else
  say "-- 门禁 2/2：同提交 L1+L2 报告（tests/e2e/ptt_e2e/gate.py --l12-only）"
  command -v python3 >/dev/null 2>&1 || die "缺少 python3，无法检查 e2e 报告。下一步：xcode-select --install 或安装 python3。"
  grc=0
  gout="$(PYTHONPATH="$PTT_ROOT/tests/e2e" python3 -m ptt_e2e.gate --l12-only 2>&1)" || grc=$?
  printf '%s\n' "$gout" | sed 's/^/  /'
  if [ "$grc" != "0" ]; then
    die "同提交 L1+L2 报告未通过。下一步：bash scripts/e2e.sh --level all（一次跑完 L1+L2+L3，写进同一份 report.json）后重试。"
  fi
fi

# ---- 3. 构建（透传 build-dmg.sh；both 时由它串行构建两包）
say ""
say "-- 构建：PTT_RELEASE_VERSION=${VERSION} bash scripts/build-dmg.sh --pack ${PACK} --arch ${ARCH}${EXTRA_DISPLAY}"
PTT_RELEASE_VERSION="$VERSION" PTT_DIST_DIR="$DIST" bash "$PTT_ROOT/scripts/build-dmg.sh" "${BUILD_ARGS[@]}"

# ---- 4. 逐包挂载探针（独立脚本读包内 bundle-manifest.json，不依赖构建内存状态）
for p in "${PACKS[@]}"; do
  dmg="$(pack_dmg_path "$p")"
  [ -s "$dmg" ] || die "构建结束但 ${dmg} 不存在或为空。向上翻看 build-dmg.sh 的输出。"
  say ""
  say "-- 产物校验（${p}）：bash scripts/verify-dmg.sh --dmg ${dmg} --pack ${p} --version ${VERSION}"
  bash "$PTT_ROOT/scripts/verify-dmg.sh" --dmg "$dmg" --pack "$p" --version "$VERSION" \
    || die "${p} 包产物探针未通过。下一步：看上方 [FAIL] 项；构建期问题回查 build-dmg.sh，清单问题核对 bundle-manifest.json。"
done

# ---- 5. 产物（每包一个 DMG + 同名 .sha256）
say ""
for p in "${PACKS[@]}"; do
  dmg="$(pack_dmg_path "$p")"
  say "-- 产物：${dmg}（$(du -h "$dmg" | cut -f1)）"
  cat "$dmg.sha256"
done

# ---- 6. SBOM（dist/sbom/，不新增依赖）
SBOM_DIR="$DIST/sbom"
mkdir -p "$SBOM_DIR" || die "无法创建 ${SBOM_DIR}。"
say ""
say "-- SBOM（${SBOM_DIR}）"
make_tmp_file META_JSON
cargo metadata --format-version 1 --locked > "$META_JSON" 2>/dev/null \
  || die "cargo metadata 失败，无法生成 cargo SBOM。下一步：在仓库根运行 cargo metadata 看报错（缺依赖先 cargo fetch）。"
jq --arg created "$BUILT_AT" --arg name "TongChuanXiang-${VERSION}-cargo" --arg sha "$GIT_SHA" '
  def sid: "SPDXRef-Package-cargo-" + (gsub("[^A-Za-z0-9.-]"; "-") | .[0:120]);
  [.packages[] | select(.name != null) | {name: .name, version: (.version // ""), license: (.license // "NOASSERTION")}]
  | unique_by(.name, .version)
  | . as $pkgs
  | {
      spdxVersion: "SPDX-2.3",
      dataLicense: "CC0-1.0",
      SPDXID: "SPDXRef-DOCUMENT",
      name: $name,
      documentNamespace: ("https://spdx.org/spdxdocs/" + $name + "-" + $sha),
      creationInfo: {created: $created, creators: ["Tool: scripts/release.sh"]},
      packages: [$pkgs[] | {
        SPDXID: ((.name + "-" + (.version // "")) | sid),
        name: .name, versionInfo: .version,
        licenseDeclared: .license, licenseConcluded: .license,
        downloadLocation: "NOASSERTION"
      }],
      relationships: [$pkgs[] | {
        spdxElementId: "SPDXRef-DOCUMENT", relationshipType: "DESCRIBES",
        relatedSpdxElement: ((.name + "-" + (.version // "")) | sid)
      }]
    }' "$META_JSON" > "$SBOM_DIR/cargo.spdx.json" || die "生成 cargo SPDX 失败（jq 处理 cargo metadata）。"

if command -v pnpm >/dev/null 2>&1; then
  if pnpm -C "$PTT_ROOT/apps/desktop" licenses list --json > "$SBOM_DIR/.npm-licenses.json" 2>/dev/null; then
    jq --arg created "$BUILT_AT" --arg name "TongChuanXiang-${VERSION}-npm" --arg sha "$GIT_SHA" '
      def sid: "SPDXRef-Package-npm-" + (gsub("[^A-Za-z0-9.-]"; "-") | .[0:120]);
      [to_entries[] | .key as $lic | .value[] | {name: .name, version: ((.versions // []) | join(",")), license: $lic}]
      | unique_by(.name, .version)
      | . as $pkgs
      | {
          spdxVersion: "SPDX-2.3",
          dataLicense: "CC0-1.0",
          SPDXID: "SPDXRef-DOCUMENT",
          name: $name,
          documentNamespace: ("https://spdx.org/spdxdocs/" + $name + "-" + $sha),
          creationInfo: {created: $created, creators: ["Tool: scripts/release.sh"]},
          packages: [$pkgs[] | {
            SPDXID: ((.name + "-" + (.version // "")) | sid),
            name: .name, versionInfo: .version,
            licenseDeclared: .license, licenseConcluded: .license,
            downloadLocation: "NOASSERTION"
          }],
          relationships: [$pkgs[] | {
            spdxElementId: "SPDXRef-DOCUMENT", relationshipType: "DESCRIBES",
            relatedSpdxElement: ((.name + "-" + (.version // "")) | sid)
          }]
        }' "$SBOM_DIR/.npm-licenses.json" > "$SBOM_DIR/npm.spdx.json" || die "生成 npm SPDX 失败（jq 处理 pnpm licenses 输出）。"
    rm -f "$SBOM_DIR/.npm-licenses.json"
    say "  cargo.spdx.json、npm.spdx.json 已生成（$(du -h "$SBOM_DIR" | cut -f1)）"
  else
    rm -f "$SBOM_DIR/.npm-licenses.json"
    warn "pnpm licenses list --json 失败，跳过 npm SBOM（不影响发布产物，manifest 的 sbom 只列实际存在的文件）。"
  fi
else
  warn "没有 pnpm，跳过 npm SBOM（不影响发布产物）。"
fi

# ---- 7. 发布清单
ART_ROWS=""
append_artifact() {
  local f="$1" name
  name="$(basename "$f")"
  [ -f "$f" ] || die "产物 ${f} 不存在，无法写发布清单。"
  ART_ROWS="${ART_ROWS}${name}"$'\t'"$(file_bytes "$f")"$'\t'"$(sha256_of "$f")"$'\n'
}
MODEL_PACKS_JSON='[]'
for p in "${PACKS[@]}"; do
  dmg="$(pack_dmg_path "$p")"
  append_artifact "$dmg"
  append_artifact "$dmg.sha256"
  MODEL_PACKS_JSON="$(printf '%s' "$MODEL_PACKS_JSON" | jq \
    --arg p "$p" \
    --arg dname "$(basename "$dmg")" --argjson dbytes "$(file_bytes "$dmg")" --arg dsha "$(sha256_of "$dmg")" \
    --arg sname "$(basename "$dmg").sha256" --argjson sbytes "$(file_bytes "$dmg.sha256")" --arg ssha "$(sha256_of "$dmg.sha256")" \
    '. + [{pack: $p,
           dmg: {name: $dname, bytes: $dbytes, sha256: $dsha},
           sha256_file: {name: $sname, bytes: $sbytes, sha256: $ssha}}]')" \
    || die "生成 model_packs 清单失败（${p}）。"
done
artifacts_json="$(printf '%s' "$ART_ROWS" | jq -R -s 'split("\n") | map(select(length>0) | split("\t") | {name: .[0], bytes: (.[1]|tonumber), sha256: .[2]})')"
[ -n "$artifacts_json" ] || die "发布清单的 artifacts 为空。"

licenses_json="$(printf '%s\n' "${LICENSES[@]}" | jq -R -s 'split("\n") | map(select(length>0))')"
sbom_files='[]'
for s in sbom/cargo.spdx.json sbom/npm.spdx.json; do
  if [ -f "$DIST/$s" ]; then sbom_files="$(printf '%s' "$sbom_files" | jq --arg s "$s" '. + [$s]')"; fi
done

make_tmp_file MANIFEST_TMP
jq -n \
  --arg version "$VERSION" --arg git_sha "$GIT_SHA" --arg built_at "$BUILT_AT" \
  --arg arch "$ARCH" --arg model_pack_mode "$PACK" \
  --argjson model_packs "$MODEL_PACKS_JSON" \
  --argjson artifacts "$artifacts_json" --argjson licenses "$licenses_json" --argjson sbom "$sbom_files" \
  '{version: $version, git_sha: $git_sha, built_at: $built_at, arch: $arch,
    model_pack_mode: $model_pack_mode, model_packs: $model_packs, artifacts: $artifacts,
    licenses: $licenses, sbom: $sbom}' \
  > "$MANIFEST_TMP" || die "生成发布清单失败。"
mv -f "$MANIFEST_TMP" "$DIST/release-manifest.json" || die "无法写 ${DIST}/release-manifest.json。"

say ""
say "== 发布完成 =="
say "  ${DIST}/release-manifest.json"
for p in "${PACKS[@]}"; do say "  $(pack_dmg_path "$p")"; done
say "  许可：${#LICENSES[@]} 份；SBOM：$(printf '%s' "$sbom_files" | jq -r 'if length == 0 then "无" else join("、") end')"
