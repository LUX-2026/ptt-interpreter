"""e2e L4 · C2 纯云端发言（Gemini live）：H3 wav → 云端 → 译音经 BlackHole 2ch 录回。

真实 ADC + 真实网络，**可能计费、会出声**；默认关闭，直接 pytest 也需 `PTT_E2E_CLOUD=1`。
agent 不执行本用例。只用 `tests/audio-golden/m3a_zh_request.wav`（合成语音）与固定参考文本。
"""

from __future__ import annotations

import time

import pytest

from ptt_e2e import l4_support, metrics
from ptt_e2e.app_driver import AppDriver
from ptt_e2e.audio_io import Recorder, check_xruns, find_device, read_wav
from ptt_e2e.events import payload


@pytest.mark.l4
@pytest.mark.scenario("C2")
def test_c2_cloud_speak_gemini_live(case, thresholds, run_dir):
    """C2 纯云端发言：H3 中文 wav → Gemini live → 确认窗 → 发送 → BlackHole 2ch 录回译音。"""
    l4_support.require_l4(case, needs=("l4:c2",), need_host_mic=True)
    bh = find_device("BlackHole 2ch", kind="input")
    d = run_dir / "c2"
    d.mkdir(parents=True, exist_ok=True)
    drv = AppDriver(d, config=l4_support.c2_config())
    x, sr = read_wav(l4_support.M3A_WAV)
    t0_ms = l4_support.wall_ms()
    with drv, Recorder(bh) as rec:
        try:
            l4_support.wait_link_live(drv, "speak", timeout=90)
        except TimeoutError as e:
            l4_support.skip_if_external(drv.log, "C2 云端发言腿未进入 live")
            raise AssertionError(str(e)) from e
        drv.action("hold_down")
        drv.log.wait_for("mic_ready", lambda e: payload(e).get("ready") is True, timeout=10)
        drv.action("mic_feed", path=str(l4_support.M3A_WAV))
        time.sleep(len(x) / sr + 1.0)
        drv.action("hold_up")
        try:
            req = drv.log.wait_for("confirm_request", timeout=90)
        except TimeoutError as e:
            l4_support.skip_if_external(drv.log, "C2 等不到云端确认句")
            raise AssertionError(str(e)) from e
        p = payload(req)
        t_send = time.monotonic()
        drv.action("confirm_send")
        try:
            t_first, _ = l4_support.wait_recorded_playback(rec, timeout=120)
        except TimeoutError as e:
            l4_support.skip_if_external(drv.log, "C2 没录到云端译音")
            raise AssertionError(str(e)) from e
        recording = rec.stop()
    usage = l4_support.read_usage_tables(d / "db", t0_ms)
    first_audio_ms = (t_first - t_send) * 1000

    recording.save(d / "recorded.wav")
    check_xruns(case, recording)  # E-14：录回丢帧时音频度量不可信
    a = metrics.analyze(recording.samples, recording.rate)
    voiced_ms = metrics.voiced_span_ms(recording.samples, recording.rate)
    gap_count = len(metrics.gaps(a))
    assert a.first_active_ms is not None, "BlackHole 2ch 录回全静音（云端译音没有写进虚拟麦）"
    assert metrics.has_audible_content(recording.samples, recording.rate), "录回没有可听内容"

    subs = [e for e in drv.log.events
            if e["event"] == "subtitle_final" and payload(e).get("chain") == "speak"]
    cloud_subs = [s for s in subs if payload(s).get("scheme") == "cloud"]
    assert cloud_subs, "发言链没有 scheme=cloud 的字幕（云端方案标识缺失）"
    sub = cloud_subs[0]
    sub_raw = payload(sub).get("raw") or ""
    sub_translated = l4_support.translation_of(drv.log, sub)
    assert sub_raw.strip(), "发言云字幕原文为空"
    assert sub_translated and sub_translated.strip(), "发言云字幕译文为空"
    assert l4_support.looks_like_lang(sub_translated, "en"), \
        f"目标语言不是英文（en）：长度 {len(sub_translated)}，字符构成不符合英文"

    assert str(p.get("raw") or "").strip(), "确认窗原文为空"
    assert str(p.get("translated") or "").strip(), "确认窗译文为空"
    assert l4_support.looks_like_lang(p.get("translated"), "en"), \
        "确认窗译文不是英文（en）"
    assert p.get("engine") != "system_mt", "确认窗走了系统翻译，不是云端方案"

    bad_scheme = [payload(s).get("scheme") for s in subs if payload(s).get("scheme") != "cloud"]
    assert bad_scheme == [], f"出现非云端方案的发言字幕（疑似回本地）：{bad_scheme}"
    assert l4_support.degraded_events(drv.log) == [], \
        f"出现降级事件：{l4_support.degraded_events(drv.log)}"
    states = l4_support.cloud_link_states(drv.log, "speak")
    live_states = [s for s in states if s.get("phase") == "live"]
    assert live_states, f"发言云端腿没有 live 相位：{states}"
    assert any(s.get("mode") == "live" for s in live_states), \
        f"C2 云端发言腿不是 live 模式：{states}"
    assert not any(p.get("scheme") == "local" for p in l4_support.link_states(drv.log, "speak")), \
        "同一轮发言出现了本地腿 link_state（回本地方案）"

    cloud = usage["cloud"]
    assert cloud, "cloud_usage 没有本轮记录（云端调用次数=0）"
    row = max(cloud, key=lambda r: r.get("ts", 0))
    assert row.get("provider") == "gemini", f"usage provider 不是 gemini：{row.get('provider')}"
    assert row.get("mode") == "live", f"C2 票面要求 live 模式，usage 实际：{row.get('mode')}"
    assert (row.get("audio_ms") or 0) > 0 or (row.get("in_tokens") or 0) > 0 \
        or (row.get("out_tokens") or 0) > 0, f"usage 计数全为 0：{row}"

    case.values["cloud_calls"] = len(cloud)
    case.values["cloud_mode"] = row.get("mode")
    case.values["cloud_audio_ms"] = sum(int(r.get("audio_ms") or 0) for r in cloud)
    case.values["cloud_in_tokens"] = sum(int(r.get("in_tokens") or 0) for r in cloud)
    case.values["cloud_out_tokens"] = sum(int(r.get("out_tokens") or 0) for r in cloud)
    case.values["gemini_model"] = l4_support.gemini_live_model()
    case.values["recorded_voiced_ms"] = voiced_ms
    case.values["recorded_active_ratio"] = round(a.active_ratio, 3)
    case.values["recorded_gap_count"] = gap_count
    case.values["first_audio_ms"] = round(first_audio_ms, 1)
    case.values["recorded_dbfs_peak"] = round(a.peak_dbfs, 1)
    case.values["confirm_raw_len"] = len(str(p.get("raw") or ""))
    case.values["confirm_translated_len"] = len(str(p.get("translated") or ""))
    case.add(thresholds.judge("c2.recorded_voiced_ms", voiced_ms, record_only=True))
    case.add(thresholds.judge("c2.recorded_gap_count", gap_count, record_only=True))
    case.add(thresholds.judge("c2.first_audio_ms", round(first_audio_ms, 1), record_only=True))
    case.evidence.update({"recorded": "c2/recorded.wav", "events": "c2/events.ndjson"})
    case.notes.append("C2 走 Gemini live 模式（model=" + str(case.values["gemini_model"])
                      + "）；Speak 目标语言取 lang.peer（zh→en）；录回起止按 BlackHole 2ch 电平判断，不依赖 tray_state.on_air。")
    case.notes.append("可能计费：cloud_usage 只记调用次数/音频毫秒/tokens，不估算费用。")
    assert not drv.log.find("e2e_error"), "app 报 e2e_error（看事件文件）"
