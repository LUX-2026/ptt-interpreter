#!/usr/bin/env bash
# 评测/语料脚本的 Python 环境：.cache/eval-venv（默认官方 PyPI，可用 UV_INDEX_URL 指定镜像）+ 解压本地模型到 .cache/eval-work。幂等。
# 用法：bash scripts/eval-env.sh [--help]    前置：已跑 fetch-models.sh；失败先看 CONTRIBUTING.md
# 行为：venv 缺 python（上次中断的半截 venv）会删掉重建；依赖已装好则不联网；模型包先解压到临时目录再改名，
#   中断不会留下半截目录；pip 安装有超时。
#   注意：uv 创建 3.11 venv 时若本机没有 Python 3.11，uv 会自行下载 Python（来自 GitHub），可先 brew install python@3.11。
# 退出码：0 成功；1 失败；2 用法错误/缺依赖（uv）或缺模型（先 fetch-models.sh）。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
need_cmd uv "brew install uv（或 pip install uv）"
need_cmd tar
V=.cache/eval-venv; W=.cache/eval-work; M=.cache/models
if [ -d "$V" ] && [ ! -x "$V/bin/python" ]; then
  warn "$V 不完整（上次创建中断？），删除后重建"
  safe_rm_rf "$PTT_ROOT/$V" "$PTT_ROOT/.cache"
fi
if [ ! -d "$V" ]; then
  ( export UV_HTTP_TIMEOUT=60; with_timeout 600 uv venv --python 3.11 "$V" ) \
    || { safe_rm_rf "$PTT_ROOT/$V" "$PTT_ROOT/.cache" || true; die "创建 venv 失败。下一步：brew install python@3.11 后重试，或检查网络（uv 可能在下载 Python）"; }
fi
# shellcheck disable=SC1091
source "$V/bin/activate"
PKGS="sherpa-onnx numpy soundfile scipy jiwer cn2an praatio"
if python -c "import sherpa_onnx, numpy, soundfile, scipy, jiwer, cn2an, praatio" >/dev/null 2>&1; then
  echo "Python 依赖已就绪，跳过安装"
else
  # shellcheck disable=SC2086
  uv_pip_install $PKGS || die "安装 Python 依赖失败（PyPI 不可用）。下一步：检查网络/代理后重跑，或设置 UV_INDEX_URL 指向可用镜像"
fi
mkdir -p "$W"
for t in sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17 kokoro-int8-multi-lang-v1_1; do
  if [ ! -d "$W/$t" ]; then
    [ -f "$M/$t.tar.bz2" ] || need_user "缺模型 ${t}。下一步：bash scripts/fetch-models.sh"
    extract_tar_atomic "$M/$t.tar.bz2" "$W" "$t" || die "解压 $t 失败"
  fi
done
echo "eval-env OK"
