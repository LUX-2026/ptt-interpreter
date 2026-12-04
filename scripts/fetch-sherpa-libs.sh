#!/usr/bin/env bash
# 下载并校验 sherpa-onnx 静态库归档到 SHERPA_ONNX_ARCHIVE_DIR（默认 .cache/sherpa-libs），供 sherpa-onnx-sys 的 build.rs 离线使用。
# 用法：bash scripts/fetch-sherpa-libs.sh [--help] [--dry-run] [--arch arm64|x64|all]
#   无参数等同 --arch all：下载 arm64 与 x64 两份（--arch universal 构建需要两份；各约 20MB）。
#   --arch arm64 / x64：只下载指定架构（Apple 芯片开发机只做 arm64 时可用）。
#   --dry-run：只打印源顺序与本地状态，不联网、不建目录、不加锁；退出 0。
# 清单：spec/models-manifest.json 的 .libs 段（每项 file / sha256 / mirrors；sha256 为 GitHub 官方 asset digest）。
#   mirrors 按书写顺序尝试（清单里 gh-proxy.com 为第三方代理，sha256 必校验，不符即丢弃换源）；官方地址兜底。
# 不解压：sherpa-onnx-sys 的 build.rs 直接读取归档文件名，所以这里只保证“文件名正确 + sha256 正确”。
# 环境变量：SHERPA_LIBS_DIR=.cache/sherpa-libs   须与 .cargo/config.toml 的 SHERPA_ONNX_ARCHIVE_DIR 一致（默认即一致）
#   MANIFEST=spec/models-manifest.json   清单路径（测试用）
#   PTT_GITHUB_PROXY=https://你信任的GitHub加速前缀/   可选：先试该前缀（sha256 仍强制校验），失败回落清单源；必须以 https:// 开头
#   PTT_USE_PROXY=1            改为走系统代理（默认直连，原因同 fetch-models.sh：本机 HTTP 代理会掐断大文件）
#   PTT_MAX_RESUME=30 PTT_RETRY_DELAY=3   单个源断线续传的最大次数与间隔秒数
# 落盘：先写 <文件>.part，sha256 通过才改名；网络中断保留 .part，重跑自动续传；同目录同时只允许一个实例（.fetch-sherpa.lock）。
# 退出码：0 全部就绪（含 --dry-run）；1 有下载或校验失败（可重跑续传）；2 用法错误、缺依赖或清单问题。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
enter_root

ARCH="all"; DRY=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --dry-run) DRY=1 ;;
    --arch) [[ $# -ge 2 ]] || usage_err "--arch 需要取值（arm64|x64|all）"; ARCH="$2"; shift ;;
    --arch=*) ARCH="${1#--arch=}" ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
case "$ARCH" in arm64|x64|all) ;; *) usage_err "--arch 只能是 arm64、x64 或 all：$ARCH" ;; esac

need_cmd jq "brew install jq（或先运行 bash scripts/bootstrap.sh）"
need_cmd curl
need_cmd shasum
MANIFEST="${MANIFEST:-spec/models-manifest.json}"
DIR="${SHERPA_LIBS_DIR:-.cache/sherpa-libs}"
MAX_RESUME="${PTT_MAX_RESUME:-30}"
RETRY_DELAY="${PTT_RETRY_DELAY:-3}"
[[ -f "$MANIFEST" ]] || need_user "找不到清单 ${MANIFEST}（检查 MANIFEST 环境变量或 git checkout -- spec/models-manifest.json）"
jq -e '(.libs | type) == "object"' "$MANIFEST" >/dev/null 2>&1 || need_user "清单 $MANIFEST 缺少 libs 段或不是有效 JSON"
GH_PROXY="${PTT_GITHUB_PROXY:-}"
if [[ -n "$GH_PROXY" ]]; then
  case "$GH_PROXY" in https://*) ;; *) usage_err "PTT_GITHUB_PROXY 必须以 https:// 开头：$GH_PROXY" ;; esac
fi
NET=(--noproxy '*')
if [[ "${PTT_USE_PROXY:-0}" == "1" ]]; then NET=(); fi
CURL_QUIET=""; [[ -t 2 ]] || CURL_QUIET="-sS"
sha() { shasum -a 256 "$1" | awk '{print $1}'; }

# ---- 清单查询：tok 为 osx-arm64 或 osx-x64（匹配 file 字段）
lib_get() { # tok 字段名 -> 值（无则空）
  jq -r --arg tok "$1" --arg k "$2" \
    '.libs | to_entries[] | select(.key | startswith("sherpa-")) | select(.value.file | contains($tok)) | .value[$k] // empty' "$MANIFEST" | head -n 1
}
# 候选下载地址：每行 url<TAB>是否第三方代理（true/false）；PTT_GITHUB_PROXY 作为最优先的第三方前缀
candidates() {
  local tok="$1" official
  if [[ -n "$GH_PROXY" ]]; then
    official="$(jq -r --arg tok "$tok" '.libs | to_entries[] | select(.key | startswith("sherpa-")) | select(.value.file | contains($tok)) | .value.mirrors[] | select((.third_party_proxy // false) != true) | .url' "$MANIFEST" | head -n 1)"
    [[ -n "$official" ]] && printf '%s\t%s\n' "${GH_PROXY%/}/$official" "true"
  fi
  jq -r --arg tok "$tok" \
    '.libs | to_entries[] | select(.key | startswith("sherpa-")) | select(.value.file | contains($tok)) | .value.mirrors[] | [.url, ((.third_party_proxy // false) | tostring)] | @tsv' "$MANIFEST"
}

# 续传下载（与 fetch-models.sh 同策略：只对传输中断类退出码续传，其余立即返回）
dl_resume() { # url part -> 0 成功；其余为最后一次 curl 退出码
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
    [[ $n -lt $MAX_RESUME ]] || return "$rc"
    echo "  [续传 $n/${MAX_RESUME}] $(basename "$part") 已有 $(wc -c < "$part" | tr -d ' ') 字节（curl 退出码 ${rc}）" >&2
    sleep "$RETRY_DELAY"
  done
}

# 下载一个架构的归档：成功返回 0（正式文件已就位且 sha256 通过）
fetch_lib() { # tok
  local tok="$1" file want dest part url third rc done_flag=0
  file="$(lib_get "$tok" file)"; want="$(lib_get "$tok" sha256)"
  [[ -n "$file" ]] || { echo "  清单 libs 段缺少 $tok 项的 file 字段" >&2; return 1; }
  case "$file" in */*|*..*) echo "  清单 file 含路径分隔符或 ..：$file" >&2; return 1 ;; esac
  dest="$DIR/$file"; part="$dest.part"
  if [[ -f "$dest" && -n "$want" && "$(sha "$dest")" == "$want" ]]; then
    echo "✓ $file 已存在且 sha256 通过"; rm -f "$part"; return 0
  fi
  while IFS=$'\t' read -r url third; do
    [[ -n "$url" ]] || continue
    if [[ "$third" == "true" && -z "$want" ]]; then
      echo "  跳过第三方代理 ${url}：没有官方 sha256，无法验证" >&2; continue
    fi
    echo "↓ $file <- $url"
    rc=0
    dl_resume "$url" "$part" || rc=$?
    # 服务器对“已完整”的续传请求会返回 416（curl 22）：若 .part 已正确则视为成功
    if [[ $rc -ne 0 && -s "$part" && -n "$want" && "$(sha "$part")" == "$want" ]]; then rc=0; fi
    if [[ $rc -ne 0 ]]; then echo "  本源下载失败（保留 .part 供续传），换下一个源" >&2; continue; fi
    if [[ -n "$want" && "$(sha "$part")" == "$want" ]]; then
      mv -f "$part" "$dest"; done_flag=1; break
    fi
    echo "  sha256 不符，删除后换源" >&2
    rm -f "$part"
  done < <(candidates "$tok")
  [[ $done_flag -eq 1 ]] || return 1
  echo "✓ $file"
  return 0
}

TOKS=()
case "$ARCH" in
  arm64) TOKS=(osx-arm64) ;;
  x64) TOKS=(osx-x64) ;;
  all) TOKS=(osx-arm64 osx-x64) ;;
esac
for tok in "${TOKS[@]}"; do
  [[ -n "$(lib_get "$tok" file)" ]] || { echo "清单 $MANIFEST 的 libs 段没有 $tok 项" >&2; exit 2; }
done

# ---- --dry-run：只读清单与本地状态，不联网、不建目录、不加锁
if [[ $DRY -eq 1 ]]; then
  echo "dry-run：不联网、不写文件。目录=${DIR}；直连=$([[ ${#NET[@]} -gt 0 ]] && echo 是 || echo '否（PTT_USE_PROXY=1）')"
  for tok in "${TOKS[@]}"; do
    file="$(lib_get "$tok" file)"; size="$(lib_get "$tok" size_bytes)"; want="$(lib_get "$tok" sha256)"
    echo "[$tok] $file  大小 ${size:-未知}  sha256 $([[ -n "$want" ]] && echo 已登记 || echo 缺失（将跳过）)"
    if [[ -f "$DIR/$file" ]]; then echo "  状态：已有（dry-run 不复算 sha256）"
    elif [[ -f "$DIR/$file.part" ]]; then echo "  状态：缺失（有 .part，可续传）"
    else echo "  状态：缺失"; fi
    n=0
    while IFS=$'\t' read -r url third; do
      [[ -n "$url" ]] || continue
      n=$((n + 1)); note=""
      [[ "$third" == "true" ]] && note="，第三方代理，必须通过官方 sha256"
      echo "  源 $n${note}：$url"
    done < <(candidates "$tok")
  done
  echo "dry-run 结束。"
  exit 0
fi

mkdir -p "$DIR" || die "无法创建 ${DIR}（检查权限/磁盘）"
acquire_lock "$DIR/.fetch-sherpa.lock"
ok=0; failed=()
for tok in "${TOKS[@]}"; do
  if fetch_lib "$tok"; then ok=$((ok+1)); else failed+=("$tok"); fi
done
echo "完成 ${ok}/${#TOKS[@]}；失败：${failed[*]:-无}"
if [[ ${#failed[@]} -ne 0 ]]; then
  echo "下一步：网络不稳时直接重跑本脚本（.part 续传）；GitHub 慢可设 PTT_GITHUB_PROXY（sha256 仍会校验）；详见 bash scripts/fetch-sherpa-libs.sh --help 与 docs/pitfalls.md。" >&2
  exit 1
fi
echo "归档已就位：${DIR}（.cargo/config.toml 的 SHERPA_ONNX_ARCHIVE_DIR 指向此处，cargo build 不再联网）"
