#!/usr/bin/env bash
# 打包前统一就绪检查：逐项列出“推荐包（build-dmg.sh --pack recommended）”所需资源是否在本机备齐且可校验，给出 绿/黄/红 与“谁来做”。
# 用法：bash scripts/packaging-readiness.sh [--json] [--arch universal|aarch64|x86_64] [--adhoc] [--no-fix] [--no-cache] [--help]
#   --json      输出 JSON：{"summary":{"red":N,"yellow":N,"green":N,"optional":N},"items":[{group,item,level,key,who,detail,next}...]}（供 build-dmg.sh 读取；optional=黄项里“可选模型未装”的条数）
#   --arch      目标架构，默认 universal（决定要不要 x64 静态库）
#   --adhoc     按 ad-hoc 签名构建：签名项记为黄（key=adhoc_signing）而不是“缺固定证书”
#   --no-fix    只检查，不动手补齐（默认会补：缺的 sherpa 静态库调 fetch-sherpa-libs.sh；只联网下载公开资源并校验哈希，幂等）
#   --no-cache  不做 mtime+size 快取，强制全量复算模型 sha256（核对缓存是否失真时用；缓存文件默认 .cache/packaging-readiness-sha.tsv）
# 检查项（每项本地复算 size/sha256，不信清单状态字）：
#   模型：清单 models[] 全部（含 driver=BlackHole pkg）——status、本地文件/目录、size、sha256、是否已解压、是否随包
#   sherpa-onnx 静态库（.cache/sherpa-libs，arm64 与 x64）；tauri-nspanel（可选增强，不阻塞出包，N-100/N-154）；签名证书；
#   随包许可文本（assets/licenses/ 下 Apache-2.0、VCTK CC BY 4.0、MeloTTS MIT 与来源说明，最小包/推荐包都随包）。
# 签名证书判定顺序（第一个命中即绿）：① 环境变量 PTT_SIGN_SHA1；② $PTT_SIGN_STATE_DIR/cert-sha1.txt（默认 .secrets/signing）首行；
#   ③ 钥匙串里唯一的同名证书（CERT_NAME=TongChuanXiang Local Sign，须是有效的代码签名身份）；③ 命中时回写 cert-sha1.txt 走快路径，
#   同名多于一份判黄并提示清理。
# 等级：绿=就绪；黄=本机资源已备但需用户操作/评审/批准（不是缺文件）；红=缺失或校验不符（我/agent 能补的就是红，补完变绿）。
#   黄的 key：needs_review（许可/音质未评审；2026-11-06 用户裁定后当前三项 TTS 模型已改 verified，正常出包不出现）、user_review_text（默认音色机器转写待核对）、user_net_approval、user_signing、adhoc_signing。
#   可选模型（不在 `profiles.recommended` 内，如 Kokoro/tts_fixed、driver[BlackHole pkg]）缺失/未校验记黄 key=optional_download，
#   但**不阻断出包**：推荐包只随 `profiles.recommended` 的 7 项，其余由应用内按需下载/向导处理。只有红项改变“可以打包”的结论。
# 环境变量（仅供测试，与 build-dmg.sh 同名）：PTT_MODELS_DIR、PTT_MODELS_MANIFEST、PTT_BLACKHOLE_PKG、SHERPA_ONNX_ARCHIVE_DIR、PTT_SIGN_SHA1、PTT_SHA_CACHE。
# sha256 快取（N-1045）：模型主权重动辄数 GB（全量约 17 秒）；按“路径 + size + mtime”命中时跳过哈希，任一变化即复算。
#   缓存文件默认 .cache/packaging-readiness-sha.tsv；--no-cache 或 PTT_SHA_CACHE=/dev/null 可强制全量复算（校验入口保留）。
# 退出码：0 全绿或仅有可选模型未装（optional_download 黄，不阻断出包）；1 有红；3 无红但有需处理的黄；2 用法错误/缺依赖。
set -euo pipefail
# signing-common 里已 source lib/common.sh（say/warn/临时文件等），并给出 CERT_NAME/SHA1_FILE/cert_sha1_in_keychain
# shellcheck source=lib/signing-common.sh
. "$(dirname "$0")/lib/signing-common.sh"
# shellcheck source=lib/model-plan.sh
. "$(dirname "$0")/lib/model-plan.sh"
enter_root

JSON=0; ARCH="universal"; ADHOC=0; FIX=1; CACHE=1
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --json) JSON=1 ;;
    --adhoc) ADHOC=1 ;;
    --no-fix) FIX=0 ;;
    --no-cache) CACHE=0 ;;
    --arch) shift; [ $# -gt 0 ] || usage_err "--arch 需要参数"; ARCH="$1" ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
case "$ARCH" in universal|aarch64|x86_64) ;; *) usage_err "--arch 只能是 universal、aarch64、x86_64。" ;; esac
need_cmd jq "brew install jq"
need_cmd shasum
[ "$(uname -s)" = "Darwin" ] || need_user "只支持 macOS（stat -f / afinfo / security）。"

MODELS_DIR="${PTT_MODELS_DIR:-$PWD/.cache/models}"
MANIFEST="${PTT_MODELS_MANIFEST:-$PWD/spec/models-manifest.json}"
MODEL_PLAN_MANIFEST="$MANIFEST"
MEMBERS="$(model_plan_members recommended)" || need_user "清单 ${MANIFEST} 的 recommended 计划解析失败"
REAL_MANIFEST="$PWD/spec/models-manifest.json"     # .libs 段只在真实清单里
SHERPA_DIR="${SHERPA_ONNX_ARCHIVE_DIR:-$PWD/.cache/sherpa-libs}"
BH_PKG_OVERRIDE="${PTT_BLACKHOLE_PKG:-}"
NATIVE="$(native_arch)"
[ -f "$MANIFEST" ] || need_user "找不到清单 ${MANIFEST}。下一步：git checkout -- spec/models-manifest.json"
jq empty "$MANIFEST" 2>/dev/null || need_user "清单 $MANIFEST 不是有效 JSON。"

make_tmp_file ROWS
# add 分组 项 级别(G|Y|R) key 谁 详情 下一步
add() {
  local d="${6:-}" n="${7:-}"
  d="$(printf '%s' "$d" | tr '\t\n' '  ')"; n="$(printf '%s' "$n" | tr '\t\n' '  ')"
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "${4:--}" "${5:--}" "$d" "$n" >> "$ROWS"
}
sha_of() { shasum -a 256 "$1" | awk '{print $1}'; }
# dir_bytes 在 lib/common.sh（与 verify-models 共用同一体积判据，N-156）
dir_ready() {   # dir_ready 目录 标志文件(逗号分隔或 -)
  local d="$1" m
  [ -d "$d" ] && [ -n "$(ls -A "$d" 2>/dev/null)" ] || return 1
  if [ "$2" != "-" ]; then for m in ${2//,/ }; do [ -f "$d/$m" ] || return 1; done; fi
  return 0
}

# ---- sha256 快取：路径 + size + mtime 命中则复用，否则复算并写回（原子替换，失败不影响检查）
SHA_CACHE="${PTT_SHA_CACHE:-$PWD/.cache/packaging-readiness-sha.tsv}"
SHA_CACHE_TMP=""
if [ "$CACHE" = 1 ] && [ "$SHA_CACHE" != "/dev/null" ]; then
  mkdir -p "$(dirname "$SHA_CACHE")" 2>/dev/null || warn "无法创建 sha 缓存目录，改为全量复算"
  SHA_CACHE_TMP="$SHA_CACHE.tmp.$$"
  if cp "$SHA_CACHE" "$SHA_CACHE_TMP" 2>/dev/null || : > "$SHA_CACHE_TMP" 2>/dev/null; then
    register_cleanup "$SHA_CACHE_TMP" "$(dirname "$SHA_CACHE")"
  else
    SHA_CACHE_TMP=""
  fi
fi
sha_of_cached() {
  local f="$1" sz mt psz pmt psha line got
  [ -n "$SHA_CACHE_TMP" ] && [ -f "$SHA_CACHE_TMP" ] || { sha_of "$f"; return 0; }
  sz="$(stat -f %z "$f")"; mt="$(stat -f %m "$f")"
  line="$(awk -F'\t' -v p="$f" '$1==p {print $2"\t"$3"\t"$4; exit}' "$SHA_CACHE_TMP" 2>/dev/null || true)"
  if [ -n "$line" ]; then
    IFS="$(printf '\t')" read -r psz pmt psha <<EOF
$line
EOF
    if [ "$psz" = "$sz" ] && [ "$pmt" = "$mt" ] && [ -n "$psha" ]; then printf '%s\n' "$psha"; return 0; fi
  fi
  got="$(sha_of "$f")"
  awk -F'\t' -v p="$f" '$1!=p' "$SHA_CACHE_TMP" > "$SHA_CACHE_TMP.n" 2>/dev/null && mv -f "$SHA_CACHE_TMP.n" "$SHA_CACHE_TMP" || true
  printf '%s\t%s\t%s\t%s\n' "$f" "$sz" "$mt" "$got" >> "$SHA_CACHE_TMP" || true
  printf '%s\n' "$got"
}
flush_sha_cache() {
  [ -n "$SHA_CACHE_TMP" ] && [ -f "$SHA_CACHE_TMP" ] || return 0
  mv -f "$SHA_CACHE_TMP" "$SHA_CACHE" 2>/dev/null || true
}

# ------------------------------------------------------------------ 1. 模型（清单 models[]）
mrows="$(jq -r '.models[] | [.id, (.status // "-"), ((.name // "-") | split(" ")[0]), ((.size_bytes // "-") | tostring), (.sha256 // "-"), (.requires_arch // "-"), ((.urls | [.modelscope, .official, .github, .huggingface] | map(select(. != null)) | .[0]) // "-"), ((.marker_files // []) | if length == 0 then "-" else join(",") end), (([(.sha256_note // "") | scan("speech_tokenizer/model.safetensors=([0-9a-f]{64})") | .[0]] | .[0]) // "-")] | @tsv' "$MANIFEST")" \
  || need_user "清单 $MANIFEST 解析失败。"
while IFS="$(printf '\t')" read -r id status dname size sha arch url markers sha2; do
  [ -n "$id" ] || continue
  member=0
  grep -qx "$id" <<< "$MEMBERS" && member=1
  detail=""; ok=1
  if [ "$arch" != "-" ] && [ "$arch" != "$NATIVE" ]; then
    add 模型 "$id" Y arch_mismatch "在 $arch 机器上核对" "仅 ${arch}，本机 ${NATIVE}，无法本地校验" "在 Apple 芯片机器上跑 bash scripts/verify-models.sh"
    continue
  fi
  if [ "$id" = "driver" ] && [ -n "$BH_PKG_OVERRIDE" ]; then f="$BH_PKG_OVERRIDE"; else f="$MODELS_DIR/${url##*/}"; fi
  if [ "$url" = "-" ]; then
    if [ "$member" -eq 0 ]; then
      add 模型 "$id" Y optional_download "应用内" "可选模型清单没有下载地址（不随推荐包，不阻断出包）" "可选：补清单 urls 后应用内即可按需下载"
    else
      add 模型 "$id" R no_url 我 "清单没有任何下载地址" "补清单 urls 并 bash scripts/fetch-models.sh"
    fi
    continue
  fi
  kind=file
  [ -d "$f" ] && kind=dir
  if [ "$kind" = dir ]; then
    hf="$f/model.safetensors"
    if [ ! -f "$hf" ]; then ok=0; detail="目录缺 model.safetensors"; else
      got="$(sha_of_cached "$hf")"; [ "$sha" = "-" ] || [ "$got" = "$sha" ] || { ok=0; detail="主权重 sha 不符（本地 ${got:0:12}…）"; }
      if [ "$sha2" != "-" ] && [ -f "$f/speech_tokenizer/model.safetensors" ]; then
        got2="$(sha_of_cached "$f/speech_tokenizer/model.safetensors")"; [ "$got2" = "$sha2" ] || { ok=0; detail="${detail}；speech_tokenizer sha 不符"; }
      elif [ "$sha2" != "-" ]; then ok=0; detail="${detail}；缺 speech_tokenizer/model.safetensors"; fi
    fi
    dir_ready "$f" "$markers" || { ok=0; detail="${detail}；标志文件不全"; }
    lsize="$(dir_bytes "$f")"
  elif [ -f "$f" ]; then
    lsize="$(stat -f %z "$f")"
    if [ "$sha" = "-" ]; then ok=0; detail="清单无 sha256，无法校验"; else
      got="$(sha_of_cached "$f")"; [ "$got" = "$sha" ] || { ok=0; detail="sha256 不符（本地 ${got:0:12}…）"; }
    fi
    case "$f" in *.tar.bz2) dir_ready "$MODELS_DIR/$dname" "$markers" || { ok=0; detail="${detail}；归档未解压到 $dname"; } ;; esac
  else
    if [ "$member" -eq 0 ]; then
      if [ "$id" = driver ]; then
        add 模型 "$id" Y optional_download "用户" "本机未装 BlackHole，且无缓存 pkg（首启向导引导安装，不阻断出包）" "可选：需要随包时联网获取官方 pkg 放到 ${MODELS_DIR}（见清单 driver 项）"
      else
        add 模型 "$id" Y optional_download "应用内" "可选模型未装：${f}（应用内按需下载，不随推荐包）" "可选：应用内设置页按需下载，或 bash scripts/fetch-models.sh $id 预装；不影响推荐包"
      fi
    else
      add 模型 "$id" R missing 我 "本地缺失：$f" "bash scripts/fetch-models.sh"
    fi
    continue
  fi
  if [ "$size" != "-" ] && [ "$lsize" != "$size" ]; then ok=0; detail="${detail}；size 本地 $lsize ≠ 清单 $size"; fi
  if [ "$id" = "driver" ]; then ship="随 dmg 附带（未装 BlackHole 时）"; elif [ "$member" -eq 0 ]; then ship="应用内按需下载（不随推荐包）"; else ship="随包"; fi
  if [ "$ok" = 0 ]; then
    if [ "$member" -eq 0 ]; then
      add 模型 "$id" Y optional_download "应用内" "可选模型本地校验不符（不随推荐包，不阻断出包）：${detail#；}" "可选：应用内重新下载，或 bash scripts/fetch-models.sh $id"
    else
      add 模型 "$id" R mismatch 我 "${detail#；}" "bash scripts/fetch-models.sh（补缺/重下不符项）；若是清单数值有误，核对上游后改 spec/models-manifest.json"
    fi
    continue
  fi
  info="size $lsize=清单、sha256 一致、${ship}、status=$status"
  case "$status" in
    verified) add 模型 "$id" G - - "$info" ;;
    needs_review) add 模型 "$id" Y needs_review 用户 "${info}（本地校验通过，待许可/音质评审，评审前不得对外分发）" "评审后改 spec/models-manifest.json 的 status 为 verified；个人自用构建加 build-dmg.sh --allow-needs-review" ;;
    *) if [ "$member" -eq 0 ]; then add 模型 "$id" Y optional_download "应用内" "${info}（可选模型 status 不是 verified，不随推荐包）" "可选：应用内下载时按 status 处理；确认后把清单 status 改为 verified"
       else add 模型 "$id" R status_not_verified 我 "${info}（status 不是 verified）" "核对后把清单 status 改为 verified，或按 status 补取"; fi ;;
  esac
done <<EOF
$mrows
EOF

# ------------------------------------------------------------------ 2. sherpa-onnx 静态库
case "$ARCH" in universal) lib_need="osx-arm64 osx-x64" ;; aarch64) lib_need="osx-arm64" ;; *) lib_need="osx-x64" ;; esac
for s in $lib_need; do
  key="sherpa-onnx-v2.0.0-$s-static-lib"
  lfile="$(jq -r --arg k "$key" '.libs[$k].file // empty' "$REAL_MANIFEST")"; lsha="$(jq -r --arg k "$key" '.libs[$k].sha256 // empty' "$REAL_MANIFEST")"; lsize="$(jq -r --arg k "$key" '.libs[$k].size_bytes // empty' "$REAL_MANIFEST")"
  if [ -z "$lfile" ] || [ -z "$lsha" ]; then add 静态库 "sherpa-onnx $s" R no_manifest 我 "清单 .libs 缺 $key" "核对 spec/models-manifest.json 的 .libs 段"; continue; fi
  lp="$SHERPA_DIR/$lfile"
  lib_state() { [ -f "$lp" ] && [ "$(sha_of "$lp")" = "$lsha" ] && [ "$(stat -f %z "$lp")" = "$lsize" ]; }
  if ! lib_state && [ "$FIX" = 1 ]; then
    [ "$JSON" = 1 ] || say "… 补齐 ${lfile}（联网下载公开资源，校验哈希）" >&2
    case "$s" in osx-arm64) sa=arm64 ;; *) sa=x64 ;; esac
    SHERPA_LIBS_DIR="$SHERPA_DIR" bash scripts/fetch-sherpa-libs.sh --arch "$sa" >&2 || true
  fi
  if lib_state; then add 静态库 "sherpa-onnx $s" G - - "${lfile}：size ${lsize}、sha256 一致"
  else add 静态库 "sherpa-onnx $s" R missing 我 "$lp 缺失或 size/sha256 不符" "bash scripts/fetch-sherpa-libs.sh --arch ${s#osx-}"; fi
done

# ------------------------------------------------------------------ 2b. 随包许可文本（最小包与推荐包都随包）
lic_missing=""
for f in Apache-2.0.txt Silero-MIT.txt FunASR-Model-License-1.1.txt VCTK-CC-BY-4.0.txt MeloTTS-MIT.txt README.md; do
  [ -s "$PWD/assets/licenses/$f" ] || lic_missing="$lic_missing $f"
done
if [ -z "$lic_missing" ]; then add 许可 "随包许可文本" G - - "assets/licenses/ 下 Apache-2.0、Silero MIT、FunASR Model License 1.1、VCTK CC BY 4.0、MeloTTS MIT 及来源说明齐全（随包进 Contents/Resources/licenses/；构建时再生成 third-party-notices.html）"
else add 许可 "随包许可文本" R missing 我 "assets/licenses/ 缺少或为空：${lic_missing# }" "从仓库恢复文件（来源见 assets/licenses/README.md 与 THIRD_PARTY_LICENSES.md）"; fi

# ------------------------------------------------------------------ 3. 需用户的项
if grep -Eq '^tauri-nspanel[[:space:]]*=[[:space:]]*[{"]' apps/desktop/src-tauri/Cargo.toml 2>/dev/null; then add 依赖 tauri-nspanel G - - "已在 apps/desktop/src-tauri/Cargo.toml 声明"
else add 依赖 tauri-nspanel G - - "可选增强，未启用（N-100：浮层/悬浮球已用 objc2-app-kit 直接设置 NSWindow，不阻塞出包）" "仅当真机验收（全屏 Space/抢焦点）不过才需用户批准联网引入：bash scripts/enable-online-deps.sh tauri-nspanel"; fi
# 证书 SHA-1 判定顺序：① PTT_SIGN_SHA1；② $SHA1_FILE 首行；③ 钥匙串里唯一的同名证书（cert_sha1_in_keychain，多份返回 2）
SIGN_SHA="${PTT_SIGN_SHA1:-}"; SIGN_SRC="环境变量 PTT_SIGN_SHA1"
[ -n "$SIGN_SHA" ] || { [ -s "$SHA1_FILE" ] && { SIGN_SHA="$(head -n 1 "$SHA1_FILE")"; SIGN_SRC="$SHA1_FILE"; }; } || true
SIGN_AMBIG=0; SIGN_UNTRUSTED=""
if [ -z "$SIGN_SHA" ]; then
  src_rc=0; cand="$(cert_sha1_in_keychain)" || src_rc=$?
  if [ "$src_rc" = 2 ]; then SIGN_AMBIG=1
  elif [ -n "$cand" ]; then
    # 只认“有效的代码签名身份”：钥匙串里有同名证书但未设信任时 find-identity 不会列出它
    if security find-identity -p codesigning 2>/dev/null | grep -qi -- "$cand"; then
      SIGN_SHA="$cand"; SIGN_SRC="钥匙串中唯一的“${CERT_NAME}”"
      # 命中后回写 cert-sha1.txt 供下次走快路径；只在目录已存在且可写时写，--no-fix 不动任何文件
      if [ "$FIX" = 1 ] && [ -d "$SIGN_STATE_DIR" ] && [ -w "$SIGN_STATE_DIR" ]; then printf '%s\n' "$cand" > "$SHA1_FILE" || true; fi
    else
      SIGN_UNTRUSTED="$cand"
    fi
  fi
fi
if [ "$ADHOC" = 1 ]; then add 签名 "固定自签证书" Y adhoc_signing 用户 "按 ad-hoc 签名构建：每次构建授权都会失效" "有固定证书后去掉 --adhoc"
elif [ -n "$SIGN_SHA" ] && security find-identity -p codesigning 2>/dev/null | grep -qi -- "$SIGN_SHA"; then add 签名 "固定自签证书" G - - "钥匙串里有 SHA-1 $SIGN_SHA 的代码签名身份（来源：${SIGN_SRC}）"
elif [ "$SIGN_AMBIG" = 1 ]; then add 签名 "固定自签证书" Y user_signing 用户 "登录钥匙串里有多份名为“${CERT_NAME}”的证书，无法确定用哪份" "在“钥匙串访问”里保留最早创建的一份、删除其余后重跑；或把要用的 SHA-1 写进 ${SHA1_FILE} / 设 PTT_SIGN_SHA1"
elif [ -n "$SIGN_UNTRUSTED" ]; then add 签名 "固定自签证书" Y user_signing 用户 "钥匙串里有“${CERT_NAME}”（SHA-1 ${SIGN_UNTRUSTED}），但它不是有效的代码签名身份（多半未设信任）" "“钥匙串访问”里双击该证书 → 信任 → 代码签名设为“始终信任”；或 bash scripts/make-signing-cert.sh --apply"
else add 签名 "固定自签证书" Y user_signing 用户 "没有固定自签证书/钥匙串里找不到（创建证书会弹钥匙串授权，需用户操作）" "bash scripts/make-signing-cert.sh --apply；只想临时试跑用 build-dmg.sh --adhoc"; fi

# ------------------------------------------------------------------ 输出
flush_sha_cache
nR="$(awk -F'\t' '$3=="R"' "$ROWS" | wc -l | tr -d ' ')"; nY="$(awk -F'\t' '$3=="Y"' "$ROWS" | wc -l | tr -d ' ')"; nG="$(awk -F'\t' '$3=="G"' "$ROWS" | wc -l | tr -d ' ')"
# 可选模型未装（optional_download）属“提示”，不阻断出包：黄项分成「需处理的黄」(nYB) 与「可选提示」(nYO)
nYO="$(awk -F'\t' '$3=="Y" && $4=="optional_download"' "$ROWS" | wc -l | tr -d ' ')"; nYB=$((nY - nYO))
if [ "$JSON" = 1 ]; then
  jq -Rn --argjson r "$nR" --argjson y "$nY" --argjson g "$nG" --argjson o "$nYO" '{summary:{red:$r,yellow:$y,green:$g,optional:$o}, items:[inputs | split("\t") | {group:.[0], item:.[1], level:({G:"green",Y:"yellow",R:"red"}[.[2]]), key:.[3], who:.[4], detail:.[5], next:.[6]}]}' < "$ROWS"
else
  say "== 全量安装包就绪检查（目标 ${ARCH}）=="
  while IFS="$(printf '\t')" read -r grp item lv key who detail next; do
    case "$lv" in G) tag="[绿]" ;; Y) tag="[黄]" ;; *) tag="[红]" ;; esac
    say "$tag $grp / $item — $detail"
    [ "$lv" = G ] || say "       谁来做：${who}；下一步：$next"
  done < "$ROWS"
  say ""
  say "合计：红 ${nR}，黄 ${nY}，绿 ${nG}。"
  [ "$nYO" -gt 0 ] && say "其中可选模型未装/未校验 ${nYO} 项：不随推荐包，应用内按需下载，不影响“可以打包”的结论。"
  if [ "$nR" -gt 0 ]; then say "有红项：先按“下一步”补齐（多数是 agent 可做的联网/生成步骤），再重跑本脚本。"
  elif [ "$nYB" -gt 0 ]; then say "无红项；黄项需用户操作或明确放行（build-dmg.sh 对应开关：--allow-needs-review / --allow-yellow）。"
  elif [ "$nYO" -gt 0 ]; then say "无可阻断项，可以 bash scripts/build-dmg.sh --pack recommended（可选模型未装，由应用内按需下载）。"
  else say "全绿，可以 bash scripts/build-dmg.sh --pack recommended。"; fi
fi
# 只有红项、或除 optional_download 外的黄项会阻断出包；可选模型未装不改变结论
if [ "$nR" -gt 0 ]; then exit 1; elif [ "$nYB" -gt 0 ]; then exit 3; fi
exit 0
