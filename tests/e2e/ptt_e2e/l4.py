"""e2e L4（真实外联层）共享常量与只读探测。

默认值来自已核销的 e2e L4 立项结论（原记录见 git 历史）；preflight 与 C1/C2/C3 用例共用这一份，避免各写一套端点/模型/项目。
这里只做只读探测：读本机 ADC 元数据、向回环 magpie 发一次 `GET /models`；不读取/打印密钥或响应体。
"""

from __future__ import annotations

import json
import os
import urllib.parse
import urllib.request
from pathlib import Path

ADC_PATH = Path.home() / ".config" / "gcloud" / "application_default_credentials.json"
GEMINI_PROJECT_DEFAULT = "gemini-poc-td-us-1-stg"
GEMINI_LOCATION_DEFAULT = "global"
MAGPIE_BASE_URL_DEFAULT = "http://127.0.0.1:3425/v1/"
MAGPIE_MODEL_DEFAULT = "opencode-go/deepseek-v4.1-flash"
# 应用要求云后端 Key 非空；magpie 实测无认证也返回 200。它是固定占位串，不是凭据、可入库、不得进日志。
MAGPIE_API_KEY = "e2e-magpie"


def magpie_base_url() -> str:
    return (os.environ.get("PTT_E2E_MAGPIE_BASE_URL") or MAGPIE_BASE_URL_DEFAULT).strip()


def magpie_model() -> str:
    return (os.environ.get("PTT_E2E_MAGPIE_MODEL") or MAGPIE_MODEL_DEFAULT).strip()


def is_loopback_url(url: str) -> bool:
    """只允许回环地址：L4 的 C3 不把夹具文本发到局域网/公网。"""
    try:
        host = urllib.parse.urlparse(url).hostname
    except ValueError:
        return False
    return host in ("127.0.0.1", "localhost", "::1")


def magpie_models_url(base_url: str | None = None) -> str:
    return f"{(base_url or magpie_base_url()).rstrip('/')}/models"


def _safe_models_url(base_url: str) -> str:
    """用于日志/预检展示的 URL：去掉 userinfo/query，避免把凭据或令牌写进报告。"""
    p = urllib.parse.urlsplit(base_url)
    port = f":{p.port}" if p.port else ""
    return f"{p.scheme}://{p.hostname or ''}{port}{(p.path.rstrip('/'))}/models"


def _read_adc_metadata() -> dict:
    """只取项目元数据；调用方不得回显其它字段（client_secret/refresh_token 等）。"""
    try:
        data = json.loads(ADC_PATH.read_text())
    except (OSError, json.JSONDecodeError):
        return {}
    return data if isinstance(data, dict) else {}


def gemini_project() -> tuple[str, str]:
    """返回 `(项目, 来源说明)`；ADC authorized_user 文件通常没有项目，回退到 spec 的默认项目。"""
    for env in ("GOOGLE_CLOUD_PROJECT", "GCLOUD_PROJECT"):
        v = os.environ.get(env, "").strip()
        if v:
            return v, f"环境变量 {env}"
    data = _read_adc_metadata()
    for key in ("quota_project_id", "project_id"):
        v = data.get(key)
        if isinstance(v, str) and v.strip():
            return v.strip(), f"ADC {key}"
    return GEMINI_PROJECT_DEFAULT, "默认项目（spec）"


def gemini_location() -> tuple[str, str]:
    for env in ("GOOGLE_CLOUD_REGION", "GOOGLE_CLOUD_LOCATION"):
        v = os.environ.get(env, "").strip()
        if v:
            return v, f"环境变量 {env}"
    return GEMINI_LOCATION_DEFAULT, "默认区域（spec）"


def probe_magpie(base_url: str | None = None, timeout: float = 2.0, opener=None) -> tuple[bool, str]:
    """`GET {base_url}models`（2 秒超时）判断 magpie 是否可用。

    `opener` 仅供 L1 单测注入，生产路径不传。返回值只含 URL/状态码/异常类型，不含响应体或凭据。
    """
    base = (base_url or magpie_base_url()).strip()
    parts = urllib.parse.urlsplit(base)
    if parts.username or parts.password:
        return False, "端点不能包含凭据；只允许本机 magpie，C3 会 SKIP"
    if not is_loopback_url(base):
        return False, f"端点主机 {parts.hostname or '?'} 不是回环地址；只允许本机 magpie，C3 会 SKIP"
    url = magpie_models_url(base)
    shown = _safe_models_url(base)
    open_ = opener or urllib.request.urlopen
    resp = None
    try:
        resp = open_(url, timeout=timeout)
        code = int(getattr(resp, "status", 200))
        if code == 200:
            return True, f"GET {shown} 返回 200（模型 {magpie_model()}）"
        return False, f"GET {shown} 返回 {code}；C3 会 SKIP"
    except Exception as e:  # noqa: BLE001 - 预检只报告不可用，不抛给用户
        return False, f"GET {shown} 不可用（{type(e).__name__}）；C3 会 SKIP"
    finally:
        if resp is not None:
            try:
                resp.close()
            except Exception:  # noqa: BLE001
                pass
