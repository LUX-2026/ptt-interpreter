#!/usr/bin/env bash
# 按 spec/models-manifest.json 下载模型与评测资源（镜像优先、断点续传、sha256/大小/gzip 校验、幂等）
# 用法：bash scripts/fetch-models.sh [--help] [--dry-run] [--group core|eval|all] [--only id]... [--max-bytes N] [id ...]
#   无参数：下载 core 分组（= `profiles.recommended` 的成员，首启推荐）；sha256 为空的未确认项报告并跳过。
#     不在推荐计划内的可选项（如 tts_fixed/Kokoro）不随无参/--group core 下载，须 --only <id> 点名。
#   压缩包型条目（.tar.bz2）：sha256 通过后幂等解压到 MODELS_DIR（归档顶层目录即落点，与应用侧一致；
#     已齐全（marker_files 都在）则跳过；解压失败会给出下一步）。
#   清单 bundle_overrides（文件名 → 清单指定小文件）：解压后把同名文件替换掉并校验 sha256，与 build-dmg.sh
#     暂存口径一致（如 VCTK 的 HF 版 lexicon.txt 3.7MB 换归档里的 35MB）；已是指定版本则跳过。
#   --group eval：下载评测资源（清单 .eval_resources[] 中 default!=false 的项）到 .cache/eval-data/；
#     默认不随普通调用下载。体积很大的项（如 AliMeeting Test/Train）default=false，必须用 --only <id> 显式点名。
#   --group all：全部 core（含 optional）+ eval 默认项。--only id / 位置参数 id：只下载指定项（core 或 eval 均可，可重复）。
#   --max-bytes N：只对清单标了 partial_ok 的评测资源生效，只取前 N 字节（纯数字，字节）；落盘名为 <file>.head-N，
#     只校验大小（截断的 gzip 无法 gzip -t）；其余项忽略并警告，照常整包下载。
#   --dry-run：只打印将使用的源与顺序、已有/缺失状态，不联网、不建目录、不加锁；退出 0。
# 环境变量：MODELS_DIR=.cache/models  EVAL_DIR=.cache/eval-data  MANIFEST=spec/models-manifest.json
#   PTT_USE_PROXY=1            改为走系统代理（默认对所有下载直连 curl --noproxy '*'：本机 HTTP 代理会掐断大文件，
#                              症状 curl: (18) transfer closed / SSL_ERROR_SYSCALL；本机 HTTP 代理会掐断大文件）
#   PTT_GITHUB_PROXY=https://你信任的GitHub加速前缀/   可选；仅 core 分组：github.com 下载先走该前缀（sha256 仍会校验），失败再直连
#   PTT_MAX_RESUME=30 PTT_RETRY_DELAY=3   单个源断了自动续传的最大次数与间隔秒数；用完换下一个源
# 源顺序（C10：官方源与镜像均可回退）：core 为清单 urls 的登记顺序，HF 仓库先 hf-mirror.com 再 huggingface.co；
#   eval 为清单 mirrors 数组的书写顺序。每个源：连接超时 15s、60s 内速度低于 10KB/s 视为停滞。
#   第三方代理镜像（mirrors 里 third_party_proxy=true，如 gh-proxy.com）必须有官方 sha256 才会使用，不符即丢弃并换源；
#   无官方校验值的资源（sha256=null）跳过所有第三方代理，下载后把本机 sha256 追加到 <EVAL_DIR>/SHA256-recorded.txt。
# 落盘：先写 <文件>.part，校验通过才改名为正式文件，所以正式文件名要么完整要么不存在；
#   校验不符自动删除 .part 并换源；网络中断时保留 .part 供重跑续传（不需要了可手动删 *.part）。
#   同一目录同时只允许一个实例（.fetch.lock，持有者已退出的残留锁会自动接管）。
# 退出码：0 全部成功（含 --dry-run）；1 有下载失败；2 用法错误/缺依赖/清单问题/未知参数/未知 group 或 id。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
# shellcheck source=lib/model-plan.sh
. "$(dirname "$0")/lib/model-plan.sh"
enter_root

IDS=()
GROUP=""
DRY=0
MAX_BYTES=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --dry-run) DRY=1 ;;
    --group) [[ $# -ge 2 ]] || usage_err "--group 需要取值（core|eval|all）"; GROUP="$2"; shift ;;
    --group=*) GROUP="${1#--group=}" ;;
    --only) [[ $# -ge 2 ]] || usage_err "--only 需要一个资源 id"; IDS+=("$2"); shift ;;
    --only=*) IDS+=("${1#--only=}") ;;
    --max-bytes) [[ $# -ge 2 ]] || usage_err "--max-bytes 需要取值（字节数）"; MAX_BYTES="$2"; shift ;;
    --max-bytes=*) MAX_BYTES="${1#--max-bytes=}" ;;
    -*) usage_err "未知参数：$1" ;;
    *) IDS+=("$1") ;;
  esac
  shift
done
case "$GROUP" in ""|core|eval|all) ;; *) usage_err "未知 group：${GROUP}（可选：core eval all）" ;; esac
if [[ -n "$MAX_BYTES" ]]; then
  [[ "$MAX_BYTES" =~ ^[0-9]+$ && "$MAX_BYTES" -gt 0 ]] || usage_err "--max-bytes 必须是正整数（字节）：$MAX_BYTES"
fi

need_cmd jq "brew install jq"
need_cmd curl
need_cmd shasum
MANIFEST="${MANIFEST:-spec/models-manifest.json}"
MODEL_PLAN_MANIFEST="$MANIFEST"
DIR="${MODELS_DIR:-.cache/models}"
EVAL_DIR="${EVAL_DIR:-.cache/eval-data}"
MAX_RESUME="${PTT_MAX_RESUME:-30}"
RETRY_DELAY="${PTT_RETRY_DELAY:-3}"
[[ -f "$MANIFEST" ]] || need_user "找不到清单 ${MANIFEST}（检查 MANIFEST 环境变量或 git checkout -- spec/models-manifest.json）"
jq -e '.models | type == "array"' "$MANIFEST" >/dev/null 2>&1 || need_user "清单 $MANIFEST 不是有效 JSON 或缺少 models 数组"
jq -e '(.eval_resources // []) | type == "array"' "$MANIFEST" >/dev/null 2>&1 || need_user "清单 $MANIFEST 的 eval_resources 不是数组"
GH_PROXY="${PTT_GITHUB_PROXY:-}"
if [[ -n "$GH_PROXY" ]]; then
  case "$GH_PROXY" in https://*) ;; *) usage_err "PTT_GITHUB_PROXY 必须以 https:// 开头：$GH_PROXY" ;; esac
fi
# 默认直连：本机 HTTP 代理（如 127.0.0.1:7897）会掐断大文件传输；PTT_USE_PROXY=1 才走代理
NET=(--noproxy '*')
if [[ "${PTT_USE_PROXY:-0}" == "1" ]]; then NET=(); fi
sha() { shasum -a 256 "$1" | awk '{print $1}'; }
fsize() { if [[ -f "$1" ]]; then wc -c < "$1" | tr -d ' '; else echo 0; fi; }
# 非终端（被 bootstrap/日志捕获）时不画进度条，只保留错误信息
CURL_QUIET=""; [[ -t 2 ]] || CURL_QUIET="-sS"

# ---- 清单查询
ekind() { # id -> core|eval|""
  if jq -e --arg id "$1" '.models[] | select(.id==$id)' "$MANIFEST" >/dev/null 2>&1; then echo core
  elif jq -e --arg id "$1" '(.eval_resources // [])[] | select(.id==$id)' "$MANIFEST" >/dev/null 2>&1; then echo eval
  fi
}
ef() { jq -r --arg id "$1" --arg k "$2" '(.eval_resources // [])[] | select(.id==$id) | .[$k] // ""' "$MANIFEST"; }

# core：候选下载地址（按优先级逐行输出）
candidates() {
  jq -r --arg id "$1" '.models[] | select(.id==$id) | .urls | [.modelscope, .official, .github, .huggingface] | .[] | select(. != null)' "$MANIFEST" |
  while read -r u; do
    case "$u" in
      https://huggingface.co/*) echo "${u/huggingface.co/hf-mirror.com}"; echo "$u" ;;
      https://github.com/*) if [[ -n "$GH_PROXY" ]]; then echo "${GH_PROXY%/}/$u"; fi; echo "$u" ;;
      *) echo "$u" ;;
    esac
  done
}
# eval：镜像列表（每行 url<TAB>third_party_proxy<TAB>region）
eval_mirrors() {
  jq -r --arg id "$1" '(.eval_resources // [])[] | select(.id==$id) | (.mirrors // [])[] | [.url, ((.third_party_proxy // false) | tostring), (.region // "?")] | @tsv' "$MANIFEST"
}

# ---- 下载原语
# 整包续传：直连、断了自动续传最多 MAX_RESUME 次。返回 0=curl 成功；其余=最后一次 curl 退出码
# 22(HTTP 错误含 416)/33(服务器不支持续传)/6/7/37 这类“重试也没用”的错误立即返回；18/28/35/52/55/56/92 等传输中断才续传
fetch_resume() {
  local url="$1" part="$2" n=0 rc
  while :; do
    rc=0
    # shellcheck disable=SC2086
    curl -fL $CURL_QUIET ${NET[@]+"${NET[@]}"} --connect-timeout 15 --speed-limit 10240 --speed-time 60 -C - -o "$part" "$url" || rc=$?
    [[ $rc -eq 0 ]] && return 0
    case "$rc" in
      16|18|28|35|52|55|56|92) ;;
      *) return "$rc" ;;
    esac
    n=$((n + 1))
    if [[ $n -ge $MAX_RESUME ]]; then echo "  续传 ${MAX_RESUME} 次仍未完成（已有 $(fsize "$part") 字节），换下一个源" >&2; return "$rc"; fi
    echo "  [续传 $n/${MAX_RESUME}] $(basename "$part") 已有 $(fsize "$part") 字节（curl 退出码 ${rc}）" >&2
    sleep "$RETRY_DELAY"
  done
}
# 取前 end 字节（Range 追加写入 part，可续传）。返回 0=part 已有 end 字节；1=失败
fetch_range() {
  local url="$1" part="$2" end="$3" have n=0 rc st before
  [[ -n "${HDR_FILE:-}" ]] || make_tmp_file HDR_FILE
  while :; do
    have="$(fsize "$part")"
    [[ "$have" -ge "$end" ]] && return 0
    [[ $n -lt $MAX_RESUME ]] || { echo "  续传 ${MAX_RESUME} 次仍未完成（已有 $have 字节），换下一个源" >&2; return 1; }
    n=$((n + 1)); rc=0; before="$have"
    : > "$HDR_FILE"
    # curl 输出经 head -c 截断：服务器无视 Range 返回整包时也只收所需字节；SIGPIPE 导致的非零退出码以“字节数是否够”为准
    # shellcheck disable=SC2086
    curl -fL $CURL_QUIET ${NET[@]+"${NET[@]}"} --connect-timeout 15 --speed-limit 10240 --speed-time 60 -D "$HDR_FILE" -r "$have-$((end - 1))" "$url" | head -c "$((end - have))" >> "$part" || rc=$?
    st="$(grep -a '^HTTP/' "$HDR_FILE" | tail -n 1 | awk '{print $2}' || true)"
    if [[ "$before" -gt 0 && -n "$st" && "$st" != "206" ]]; then
      # 续传请求被当成整包返回：追加的内容错位，截回原长度后放弃该源
      head -c "$before" "$part" > "$part.trim" && mv -f "$part.trim" "$part"
      echo "  服务器不支持 Range（HTTP ${st}），换下一个源" >&2
      return 1
    fi
    have="$(fsize "$part")"
    [[ "$have" -ge "$end" ]] && return 0
    case "$rc" in
      0|16|18|23|28|35|52|55|56|92) ;;
      *) echo "  下载失败（curl 退出码 ${rc}）" >&2; return 1 ;;
    esac
    [[ "$have" -gt "$before" ]] && n=0   # 有进展就不算一次“失败的续传”
    echo "  [续传 $n/${MAX_RESUME}] $(basename "$part") 已有 $have 字节（curl 退出码 ${rc}）" >&2
    sleep "$RETRY_DELAY"
  done
}

# core：下载单个文件：成功返回 0（正式文件已就位且 sha256 通过），失败返回 1
download_one() {
  local url="$1" dest="$2" want="$3" part="$2.part" rc tries=0
  while [[ $tries -lt 2 ]]; do
    tries=$((tries + 1)); rc=0
    fetch_resume "$url" "$part" || rc=$?
    if [[ $rc -ne 0 ]]; then
      if [[ -s "$part" && "$(sha "$part")" == "$want" ]]; then
        rc=0   # 其实已下完（服务器对“已完整”的续传请求返回 416）
      elif [[ $tries -lt 2 && ( $rc -eq 33 || $rc -eq 22 ) && -s "$part" ]]; then
        echo "  续传被拒绝（curl 退出码 ${rc}），丢弃 .part 从头下载" >&2
        rm -f "$part"
        continue
      else
        echo "  下载失败（curl 退出码 ${rc}）" >&2
        return 1
      fi
    fi
    if [[ "$(sha "$part")" == "$want" ]]; then mv -f "$part" "$dest"; return 0; fi
    echo "  sha256 不符，删除后换源" >&2
    rm -f "$part"
    return 1
  done
  return 1
}

# 压缩包型条目解压（X-14）：目录名 = 清单 name 的第一个词（与应用侧 ModelEntry::dir_name 一致）
archive_dir_name() { jq -r --arg id "$1" '.models[] | select(.id==$id) | (.name // "") | split(" ")[0]' "$MANIFEST"; }
archive_markers() { jq -r --arg id "$1" '.models[] | select(.id==$id) | (.marker_files // [])[]' "$MANIFEST"; }
# 目录齐全：非空，且 marker_files 全部存在。参数：目录 标志文件换行串
dir_ready() {
  local d="$1" m
  [[ -d "$d" && -n "$(ls -A "$d" 2>/dev/null)" ]] || return 1
  while IFS= read -r m; do [[ -z "$m" || -f "$d/$m" ]] || return 1; done <<< "$2"
  return 0
}
# 幂等解压：id 与已校验的 .tar.bz2 路径。已齐全则跳过；成功返回 0
unpack_archive() {
  local id="$1" arc="$2" name tmp ent abs
  name="$(archive_dir_name "$id")"
  [[ -n "$name" ]] || { echo "  清单 $id 缺 name，无法确定解压目录" >&2; return 1; }
  if dir_ready "$DIR/$name" "$(archive_markers "$id")"; then echo "  $id 已解压（$DIR/${name}）"; return 0; fi
  abs="$(cd "$DIR" && pwd -P)"   # safe_rm_rf 只接受绝对路径且须位于前缀之内
  tmp="$abs/.unpack-$id.$$"; safe_rm_rf "$tmp" "$abs"; mkdir -p "$tmp"
  if ! tar -xjf "$arc" -C "$tmp"; then
    safe_rm_rf "$tmp" "$abs"; echo "  解压失败：$(basename "$arc")；删除该包后重跑本脚本即可重下" >&2; return 1
  fi
  for ent in "$tmp"/* "$tmp"/.[!.]*; do
    [[ -e "$ent" ]] || continue
    safe_rm_rf "$abs/$(basename "$ent")" "$abs"; mv "$ent" "$DIR/"
  done
  safe_rm_rf "$tmp" "$abs"
  if ! dir_ready "$DIR/$name" "$(archive_markers "$id")"; then
    echo "  解压后 $DIR/$name 仍不齐全（归档内缺标志文件，清单可能与归档不符）" >&2; return 1
  fi
  echo "  已解压 → $DIR/$name"
}

# 清单 bundle_overrides：解压后把指定文件替换为清单指定的（更小的）版本；与 build-dmg.sh 暂存口径一致。
# 参数：id（模型条目 id）。替换文件落在 MODELS_DIR/<name>/<key>，下载后必须通过清单 sha256。
override_urls() { # id key -> 候选地址（hf_mirror → huggingface → mirror）
  jq -r --arg id "$1" --arg k "$2" '.models[] | select(.id==$id) | .bundle_overrides[$k].urls
    | [.hf_mirror, .huggingface, .mirror] | .[] | select(. != null)' "$MANIFEST"
}
apply_overrides() {
  local id="$1" name rows key want dest u ok
  name="$(archive_dir_name "$id")"
  [[ -n "$name" && -d "$DIR/$name" ]] || return 0
  rows="$(jq -r --arg id "$id" '.models[] | select(.id==$id) | (.bundle_overrides // {}) | to_entries[]
    | [.key, (.value.sha256 // "")] | @tsv' "$MANIFEST")"
  [[ -n "$rows" ]] || return 0
  while IFS=$'\t' read -r key want; do
    [[ -n "$key" ]] || continue
    case "$key" in ""|/*|*..*) echo "  清单 bundle_overrides 含非法路径：$key" >&2; return 1 ;; esac
    dest="$DIR/$name/$key"
    if [[ -f "$dest" && "$(sha "$dest")" == "$want" ]]; then
      echo "  $key 已是清单指定版本"
      continue
    fi
    [[ -n "$want" ]] || { echo "  清单 bundle_overrides.$key 缺 sha256，拒绝替换" >&2; return 1; }
    ok=0
    while IFS= read -r u; do
      [[ -n "$u" ]] || continue
      echo "↓ 替换 $id/$key <- $u"
      if download_one "$u" "$dest" "$want"; then ok=1; break; fi
      echo "  换下一个源" >&2
    done <<EOF
$(override_urls "$id" "$key")
EOF
    [[ $ok -eq 1 ]] || { echo "  $id/$key 替换失败（清单 bundle_overrides 下载/校验未通过）" >&2; return 1; }
    echo "  已替换 ${key}（清单指定版本）"
  done <<EOF
$rows
EOF
  return 0
}

# HF 仓库目录下载（需要 uvx）：hf-mirror → 官方；PyPI 用官方源（可用 UV_INDEX_URL 覆盖）。成功返回 0
fetch_hf_dir() {
  local repo="$1" dest="$2" want="$3" ep idx
  for pair in "https://hf-mirror.com|https://pypi.org/simple" \
              "https://huggingface.co|https://pypi.org/simple"; do
    ep="${pair%%|*}"; idx="${pair##*|}"
    echo "↓ ${ep#https://}/${repo}（目录；PyPI 源 ${idx#https://}）"
    if ( export HF_ENDPOINT="$ep" UV_INDEX_URL="$idx" UV_HTTP_TIMEOUT=60 HF_HUB_DOWNLOAD_TIMEOUT=60
         with_timeout 3600 uvx --from huggingface_hub hf download "$repo" --local-dir "$dest" ) \
       && [[ -f "$dest/model.safetensors" ]]; then
      if [[ "$(sha "$dest/model.safetensors")" == "$want" ]]; then return 0; fi
      echo "  sha256 不符，删除后换源" >&2
      rm -f "$dest/model.safetensors"
    else
      echo "  该源失败，换下一个" >&2
    fi
  done
  return 1
}

# eval：校验文件。参数：路径 期望sha(可空) 期望大小(可空) 是否截取(非空=只校验大小) 是否gzip(1/0)；不符返回 1 并说明原因
eval_valid() {
  local p="$1" want="$2" exp="$3" limit="$4" gz="$5" got
  got="$(fsize "$p")"
  if [[ -n "$limit" ]]; then exp="$limit"; fi
  if [[ -n "$exp" && "$got" != "$exp" ]]; then echo "  大小不符：$got 字节（期望 ${exp}）" >&2; return 1; fi
  if [[ -z "$limit" ]]; then
    if [[ -n "$want" && "$(sha "$p")" != "$want" ]]; then echo "  sha256 不符" >&2; return 1; fi
    if [[ "$gz" == "1" ]] && ! gzip -t "$p" 2>/dev/null; then echo "  gzip -t 失败（文件不完整）" >&2; return 1; fi
  fi
  return 0
}

# eval：下载一项。成功返回 0
fetch_eval() {
  local id="$1" file size want partial limit dest part gz=0 url proxy region rc ok=0 rec
  file="$(ef "$id" file)"; size="$(ef "$id" size_bytes)"; want="$(ef "$id" sha256)"; partial="$(ef "$id" partial_ok)"
  [[ -n "$file" ]] || { echo "  清单项 $id 缺 file 字段" >&2; return 1; }
  case "$file" in */*|*..*) echo "  清单项 $id 的 file 含路径分隔符或 ..：$file" >&2; return 1 ;; esac
  case "$file" in *.gz) gz=1 ;; esac
  limit=""
  if [[ -n "$MAX_BYTES" ]]; then
    if [[ "$partial" == "true" ]]; then
      if [[ -z "$size" || "$MAX_BYTES" -lt "$size" ]]; then limit="$MAX_BYTES"; fi
    else
      echo "  $id 未标 partial_ok，忽略 --max-bytes，整包下载" >&2
    fi
  fi
  dest="$EVAL_DIR/$file"; [[ -n "$limit" ]] && dest="$EVAL_DIR/$file.head-$limit"
  part="$dest.part"
  if [[ -f "$dest" ]] && eval_valid "$dest" "$want" "$size" "$limit" "$gz" 2>/dev/null; then
    echo "✓ $id 已存在且校验通过"; rm -f "$part"; return 0
  fi
  while IFS=$'\t' read -r url proxy region; do
    [[ -n "$url" ]] || continue
    if [[ "$proxy" == "true" && -z "$want" ]]; then
      echo "  跳过第三方代理 ${url}：该资源没有官方 sha256，无法验证代理返回的内容" >&2; continue
    fi
    echo "↓ $id <- ${url}（${region}）"
    rc=0
    if [[ -n "$limit" ]]; then
      fetch_range "$url" "$part" "$limit" || rc=$?
    else
      fetch_resume "$url" "$part" || rc=$?
      if [[ $rc -ne 0 && ( $rc -eq 33 || $rc -eq 22 ) && -s "$part" ]]; then
        # 续传被拒绝：若 .part 其实已完整就直接校验，否则丢弃重来一次
        if ! eval_valid "$part" "$want" "$size" "" "$gz" 2>/dev/null; then
          echo "  续传被拒绝（curl 退出码 ${rc}），丢弃 .part 从头下载" >&2
          rm -f "$part"; rc=0; fetch_resume "$url" "$part" || rc=$?
        else rc=0; fi
      fi
    fi
    if [[ $rc -ne 0 ]]; then echo "  本源下载失败（保留 .part 供续传），换下一个源" >&2; continue; fi
    if eval_valid "$part" "$want" "$size" "$limit" "$gz"; then
      mv -f "$part" "$dest"; ok=1; break
    fi
    echo "  校验不符，删除后换源" >&2
    rm -f "$part"
  done < <(eval_mirrors "$id")
  [[ $ok -eq 1 ]] || return 1
  if [[ -z "$want" ]]; then
    rec="$EVAL_DIR/SHA256-recorded.txt"
    printf '%s  %s  %sB  %s  （本机首次下载记录，来源 %s）\n' "$(sha "$dest")" "$(basename "$dest")" "$(fsize "$dest")" "$(date +%Y-%m-%d)" "$url" >> "$rec"
    echo "  已记录本机 sha256 到 $rec"
  fi
  echo "✓ $id"
  return 0
}

# ---- 选择要处理的 id
ALL_IDS=()
add_group() {
  local l
  case "$1" in
    core) while IFS= read -r l; do ALL_IDS+=("$l"); done < <(model_plan_members recommended) ;;
    all) while IFS= read -r l; do ALL_IDS+=("$l"); done < <(jq -r '.models[].id' "$MANIFEST") ;;
  esac
  case "$1" in
    eval|all) while IFS= read -r l; do ALL_IDS+=("$l"); done < <(jq -r '(.eval_resources // [])[] | select(.default != false) | .id' "$MANIFEST") ;;
  esac
}
for id in ${IDS[@]+"${IDS[@]}"}; do
  [[ -n "$(ekind "$id")" ]] || usage_err "清单里没有资源 ${id}（core：$(jq -r '[.models[].id] | join(" ")' "$MANIFEST")；eval：$(jq -r '[(.eval_resources // [])[].id] | join(" ")' "$MANIFEST")）"
  ALL_IDS+=("$id")
done
if [[ -n "$GROUP" ]]; then add_group "$GROUP"; elif [[ ${#IDS[@]} -eq 0 ]]; then add_group core; fi

# ---- --dry-run：只读清单与本地文件状态，不联网、不建目录、不加锁
dry_status() { # 路径 期望大小
  local got
  if [[ -f "$1" ]]; then
    got="$(fsize "$1")"
    if [[ -n "$2" && "$got" != "$2" ]]; then echo "已有但大小不符（$got ≠ $2）"; else echo "已有（${got} 字节${2:+，大小一致}；dry-run 不复算 sha256）"; fi
  elif [[ -f "$1.part" ]]; then echo "缺失（有 .part ${2:+$(fsize "$1.part")/$2 }字节，可续传）"
  else echo "缺失"; fi
}
if [[ $DRY -eq 1 ]]; then
  echo "dry-run：不联网、不写文件。直连=$([[ ${#NET[@]} -gt 0 ]] && echo 是 || echo '否（PTT_USE_PROXY=1）')，续传上限 ${MAX_RESUME} 次/源"
  for id in ${ALL_IDS[@]+"${ALL_IDS[@]}"}; do
    kind="$(ekind "$id")"
    if [[ "$kind" == "eval" ]]; then
      file="$(ef "$id" file)"; size="$(ef "$id" size_bytes)"; want="$(ef "$id" sha256)"; partial="$(ef "$id" partial_ok)"
      lim=""; if [[ -n "$MAX_BYTES" && "$partial" == "true" && ( -z "$size" || "$MAX_BYTES" -lt "$size" ) ]]; then lim="$MAX_BYTES"; fi
      d="$EVAL_DIR/$file"; [[ -n "$lim" ]] && d="$EVAL_DIR/$file.head-$lim"
      if [[ -n "$want" ]]; then shatxt="官方"; else shatxt="无官方值（下载后记录本机值）"; fi
      echo "[eval] $id  $file  大小 ${size:-未知}  sha256 $shatxt${lim:+  只取前 $lim 字节}"
      echo "  状态：$(dry_status "$d" "${lim:-$size}")"
      n=0
      while IFS=$'\t' read -r url proxy region; do
        [[ -n "$url" ]] || continue
        n=$((n + 1)); note=""
        if [[ "$proxy" == "true" ]]; then
          if [[ -z "$want" ]]; then note="，第三方代理且无官方 sha256 → 将被跳过"; else note="，第三方代理，必须通过官方 sha256"; fi
        fi
        echo "  源 ${n}（$region${note}）：$url"
      done < <(eval_mirrors "$id")
      [[ $n -gt 0 ]] || echo "  （清单没有任何镜像）"
    else
      want="$(jq -r --arg id "$id" '.models[] | select(.id==$id) | .sha256 // ""' "$MANIFEST")"
      first="$(candidates "$id" | head -n 1 || true)"
      if [[ -n "$want" ]]; then shatxt="已确认"; else shatxt="缺失（将跳过）"; fi
      echo "[core] $id  sha256 $shatxt"
      if [[ -n "$first" ]]; then
        echo "  状态：$(dry_status "$DIR/$(basename "$first")" "$(jq -r --arg id "$id" '.models[] | select(.id==$id) | .size_bytes // ""' "$MANIFEST")")"
        n=0; while IFS= read -r url; do n=$((n + 1)); echo "  源 ${n}：$url"; done < <(candidates "$id")
      else echo "  （清单没有任何下载地址）"; fi
      ov="$(jq -r --arg id "$id" '.models[] | select(.id==$id) | ((.bundle_overrides // {}) | keys | join("、"))' "$MANIFEST")"
      if [[ -n "$ov" ]]; then echo "  bundle_overrides：${ov} 会在解压后替换为清单指定版本（下载并校验 sha256，与 build-dmg.sh 口径一致）"; fi
    fi
  done
  echo "dry-run 结束：共 ${#ALL_IDS[@]} 项。"
  exit 0
fi

mkdir -p "$DIR" || die "无法创建 ${DIR}（检查权限/磁盘）"
acquire_lock "$DIR/.fetch.lock"
HAS_EVAL=0
for id in ${ALL_IDS[@]+"${ALL_IDS[@]}"}; do [[ "$(ekind "$id")" == "eval" ]] && HAS_EVAL=1; done
if [[ $HAS_EVAL -eq 1 ]]; then
  mkdir -p "$EVAL_DIR" || die "无法创建 ${EVAL_DIR}（检查权限/磁盘）"
  acquire_lock "$EVAL_DIR/.fetch.lock"
fi

ok=0; skipped=(); failed=()
NATIVE_ARCH="$(native_arch)"
for id in ${ALL_IDS[@]+"${ALL_IDS[@]}"}; do
  if [[ "$(ekind "$id")" == "eval" ]]; then
    if fetch_eval "$id"; then ok=$((ok+1)); else failed+=("$id"); fi
    continue
  fi
  want=$(jq -r --arg id "$id" '.models[] | select(.id==$id) | .sha256 // ""' "$MANIFEST")
  status=$(jq -r --arg id "$id" '.models[] | select(.id==$id) | .status // (if .verified then "confirmed" else "unconfirmed" end)' "$MANIFEST")
  if [[ -z "$want" ]]; then skipped+=("$id(缺sha256:${status})"); continue; fi
  arch=$(jq -r --arg id "$id" '.models[] | select(.id==$id) | .requires_arch // ""' "$MANIFEST")
  if [[ -n "$arch" && "$arch" != "$NATIVE_ARCH" ]]; then skipped+=("$id(仅 $arch)"); continue; fi
  first=$(candidates "$id" | head -n 1 || true)
  if [[ -z "$first" ]]; then skipped+=("$id(无下载地址)"); continue; fi
  if [[ "$first" =~ ^https://hf-mirror\.com/([^/]+/[^/]+)$ ]]; then
    repo="${BASH_REMATCH[1]}"; dest="$DIR/${repo#*/}"
    if [[ -f "$dest/model.safetensors" && "$(sha "$dest/model.safetensors")" == "$want" ]]; then echo "✓ $id 已存在且校验通过"; ok=$((ok+1)); continue; fi
    if ! command -v uvx >/dev/null; then echo "  缺少 uv（brew install uv）：$id 需要 uvx 下载 HF 目录" >&2; failed+=("$id"); continue; fi
    if fetch_hf_dir "$repo" "$dest" "$want"; then echo "✓ $id"; ok=$((ok+1)); else failed+=("$id"); fi
    continue
  fi
  file="$DIR/$(basename "$first")"
  if [[ -f "$file" && "$(sha "$file")" == "$want" ]]; then
    echo "✓ $id 已存在且校验通过"; rm -f "$file.part"
    if [[ "$file" == *.tar.bz2 ]] && ! unpack_archive "$id" "$file"; then failed+=("$id"); continue; fi
    if ! apply_overrides "$id"; then failed+=("$id"); continue; fi
    ok=$((ok+1)); continue
  fi
  done_flag=0
  while IFS= read -r url; do
    echo "↓ $id <- $url"
    if download_one "$url" "$file" "$want"; then done_flag=1; break; fi
    echo "  换下一个源" >&2
  done < <(candidates "$id")
  if [[ $done_flag -eq 1 ]]; then
    if [[ "$file" == *.tar.bz2 ]] && ! unpack_archive "$id" "$file"; then failed+=("$id"); continue; fi
    if ! apply_overrides "$id"; then failed+=("$id"); continue; fi
    echo "✓ $id"; ok=$((ok+1))
  else failed+=("$id"); fi
done
echo "完成 ${ok}；跳过(未确认) ${#skipped[@]}：${skipped[*]:-无}；失败 ${#failed[@]}：${failed[*]:-无}"
if [[ ${#failed[@]} -ne 0 ]]; then
  echo "下一步：网络不稳时直接重跑本脚本（.part 会续传）；GitHub 慢可设 PTT_GITHUB_PROXY；代理掐断大文件时确认没设 PTT_USE_PROXY；仍失败见 bash scripts/fetch-models.sh --help 与 docs/pitfalls.md。" >&2
  exit 1
fi
