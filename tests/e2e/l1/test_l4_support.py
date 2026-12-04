"""L1：e2e L4 共享支持（配置种子/usage 只读/语言判定/预检）——纯 Python，不联网、不出声。"""

from __future__ import annotations

import json
import sqlite3
import types
from pathlib import Path

from ptt_e2e import env_check, l4, l4_support


def test_looks_like_lang_distinguishes_target_languages():
    assert l4_support.looks_like_lang("Please send me the report before the meeting.", "en")
    assert not l4_support.looks_like_lang("请在明天会议开始之前把报告发给我", "en")
    assert l4_support.looks_like_lang("请在明天会议开始之前把报告发给我", "zh")
    assert not l4_support.looks_like_lang("Please send me the report.", "zh")
    assert not l4_support.looks_like_lang("", "en")


def test_c1_config_is_cloud_listen_only_with_adc_and_no_plaintext_key():
    cfg = l4_support.c1_config()
    assert cfg["schema_version"] == l4_support.SCHEMA_VERSION
    assert cfg["listen"]["enabled"] is True
    assert cfg["link"]["listen"]["scheme"] == "cloud"
    assert cfg["link"]["speak"]["scheme"] == "local"
    cloud = cfg["link"]["cloud"]
    assert cloud["provider"] == "gemini"
    assert cloud["fallback_local"] is False, "C1 必须让降级可见，不能被本地腿掩盖"
    assert cloud["consent"]["gemini"] is True
    assert cloud["gemini"]["mode"] == "translate"
    assert cloud["gemini"]["auth"] == "adc"
    assert "api_key" not in cloud["gemini"], "C1 不得写入任何 Key"
    assert cfg["speak"]["mode"] == "off"


def test_c2_config_is_cloud_speak_live_with_speak_direction_languages():
    cfg = l4_support.c2_config()
    # Speak 方向目标语言 = lang.peer（composition/cloud.rs::live_config）：zh→en。
    assert cfg["lang"] == {"mine": "zh", "peer": "en"}
    assert cfg["link"]["speak"]["scheme"] == "cloud"
    assert cfg["link"]["listen"]["scheme"] == "local"
    cloud = cfg["link"]["cloud"]
    assert cloud["fallback_local"] is False
    assert cloud["gemini"]["mode"] == "live"
    assert cloud["gemini"]["model"] == l4_support.gemini_live_model()
    assert cloud["gemini"]["model"] != "unknown" and "gemini" in cloud["gemini"]["model"]
    assert cloud["gemini"]["auth"] == "adc"
    assert "api_key" not in cloud["gemini"], "C2 不得写入任何 Key"


def test_gemini_live_model_name_is_read_from_rust_source():
    model = l4_support.gemini_live_model()
    assert model != "unknown" and "gemini" in model


def test_read_usage_tables_filters_by_wall_clock_and_tolerates_missing(monkeypatch, tmp_path):
    data = tmp_path / "data"
    data.mkdir()
    db = data / "session.db"
    con = sqlite3.connect(db)
    con.executescript(
        """
        CREATE TABLE cloud_usage (id INTEGER PRIMARY KEY, session_id INTEGER, ts INTEGER, provider TEXT,
                                  mode TEXT, audio_ms INTEGER, in_tokens INTEGER, out_tokens INTEGER);
        CREATE TABLE usage (id INTEGER PRIMARY KEY, session_id INTEGER, ts INTEGER, task TEXT,
                            backend TEXT, in_tokens INTEGER, out_tokens INTEGER);
        INSERT INTO cloud_usage(ts, provider, mode, audio_ms, in_tokens, out_tokens)
          VALUES (100, 'gemini', 'translate', 1000, 10, 20),
                 (300, 'gemini', 'translate', 2000, 30, 40);
        INSERT INTO usage(ts, task, backend, in_tokens, out_tokens)
          VALUES (100, 'translate', 'old', 1, 2),
                 (300, 'translate', 'magpie', 5, 6);
        """
    )
    con.commit()
    con.close()
    monkeypatch.setattr(l4_support, "DATA_DIR", data)
    got = l4_support.read_usage_tables(tmp_path / "copy", since_ms=200)
    assert [r["ts"] for r in got["cloud"]] == [300]
    assert got["cloud"][0]["audio_ms"] == 2000
    assert [r["backend"] for r in got["usage"]] == ["magpie"]

    monkeypatch.setattr(l4_support, "DATA_DIR", tmp_path / "nope")
    assert l4_support.read_usage_tables(tmp_path / "copy2", since_ms=0) == {"cloud": [], "usage": []}


def test_c3_config_uses_loopback_magpie_and_env_overrides(monkeypatch):
    monkeypatch.setenv("PTT_E2E_MAGPIE_BASE_URL", "http://127.0.0.1:9999/v1/")
    monkeypatch.setenv("PTT_E2E_MAGPIE_MODEL", "test-model")
    cfg = l4_support.c3_config()
    assert cfg["llm"]["backends"]["magpie"] == {
        "kind": "openai_compat",
        "base_url": "http://127.0.0.1:9999/v1/",
        "model": "test-model",
        "api_key": "e2e-magpie",
    }
    assert cfg["llm"]["tasks"]["translate"] == {"mode": "cloud", "primary": "magpie", "fallback": None}
    assert cfg["listen"]["enabled"] is True
    assert cfg["link"]["listen"]["scheme"] == "local"
    assert cfg["link"]["speak"]["scheme"] == "local"


def test_wait_recorded_playback_uses_audio_envelope(monkeypatch):
    import numpy as np

    rate = 48_000
    t = np.arange(rate, dtype=np.float32) / rate
    tone = (0.3 * np.sin(2 * np.pi * 440 * t)).astype(np.float32)
    zeros = np.zeros(rate, dtype=np.float32)
    frames = [zeros, tone, np.concatenate([tone[: rate // 2], zeros])]

    class FakeRec:
        rate = 48_000

        def __init__(self):
            self.i = 0

        def peek(self):
            f = frames[min(self.i, len(frames) - 1)]
            self.i += 1
            return f

    monkeypatch.setattr(l4_support.time, "sleep", lambda _s: None)
    first, end = l4_support.wait_recorded_playback(FakeRec(), timeout=5, tail_ms=600)
    assert end >= first


def test_external_reason_only_reports_codes(monkeypatch):
    assert l4_support.external_reason(types.SimpleNamespace(events=[])) is None
    degraded = {"event": "degraded", "data": {"data": {"direction": "listen", "code": "E_LINK_RATE",
                                                       "from": "cloud", "to": "local", "detail": "attempt=2"}}}
    assert l4_support.external_reason(types.SimpleNamespace(events=[degraded])) == "E_LINK_RATE attempt=2"
    reconnect = {"event": "link_state", "data": {"data": {"direction": "listen", "scheme": "cloud",
                                                          "provider": "gemini", "mode": "translate",
                                                          "phase": "reconnecting", "error": "E_LINK_DROP"}}}
    assert l4_support.external_reason(types.SimpleNamespace(events=[reconnect])) == "E_LINK_DROP（phase=reconnecting）"


def test_link_states_keeps_local_leg_visible_for_no_fallback_assertion():
    def ev(direction: str, scheme: str, phase: str = "live") -> dict:
        return {"event": "link_state",
                "data": {"data": {"direction": direction, "scheme": scheme, "phase": phase}}}

    log = types.SimpleNamespace(events=[
        ev("listen", "cloud"),
        ev("listen", "local", "degraded"),
        ev("speak", "cloud", "idle"),
    ])
    # 不过滤 scheme：本地腿必须可见，否则 C1/C2 的「没有回本地」断言会恒真。
    assert [p["scheme"] for p in l4_support.link_states(log)] == ["cloud", "local", "cloud"]
    assert [p["scheme"] for p in l4_support.link_states(log, "listen")] == ["cloud", "local"]
    assert [p["scheme"] for p in l4_support.cloud_link_states(log)] == ["cloud", "cloud"]
    assert [p["scheme"] for p in l4_support.cloud_link_states(log, "listen")] == ["cloud"]


def test_l4_preflight_marks_bad_location_or_empty_project_as_skip(monkeypatch, tmp_path):
    adc = tmp_path / "adc.json"
    adc.write_text(json.dumps({"type": "authorized_user"}))
    monkeypatch.setattr(l4, "ADC_PATH", adc)
    monkeypatch.setattr(l4, "gemini_project", lambda: ("gemini-poc-td-us-1-stg", "测试"))
    monkeypatch.setattr(l4, "gemini_location", lambda: ("us-central1", "环境变量 GOOGLE_CLOUD_REGION"))
    checks = env_check.check_l4(probe=False)
    by_id = {c.id: c for c in checks}
    assert by_id["l4.adc"].status == env_check.OK
    assert by_id["l4.gemini"].status == env_check.WARN
    assert "global" in by_id["l4.gemini"].detail
    assert by_id["l4.gemini"] in env_check.l4_blockers(checks, ("l4:c1",))

    monkeypatch.setattr(l4, "gemini_project", lambda: ("", "环境变量 GOOGLE_CLOUD_PROJECT"))
    monkeypatch.setattr(l4, "gemini_location", lambda: ("global", "默认区域"))
    checks = env_check.check_l4(probe=False)
    by_id = {c.id: c for c in checks}
    assert by_id["l4.gemini"].status == env_check.WARN
    assert "项目为空" in by_id["l4.gemini"].detail


def test_gemini_model_name_is_read_from_rust_source():
    model = l4_support.gemini_translate_model()
    assert model != "unknown" and "gemini" in model
