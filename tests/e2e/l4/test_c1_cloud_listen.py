"""e2e L4 · C1 纯云端旁听（Gemini live/translate）：夹具音频 → 系统声音 → 云端 → 字幕。

真实 ADC + 真实网络，**可能计费**；默认关闭，直接 pytest 也需 `PTT_E2E_CLOUD=1`。agent 不执行本用例。
只用 `tests/audio-golden/m3a_zh_request.wav`（合成语音）与固定参考文本；不读取真实会议音频/用户内容。
"""

from __future__ import annotations

import time

import pytest

from ptt_e2e import l4_support
from ptt_e2e.app_driver import AppDriver
from ptt_e2e.events import payload


@pytest.mark.l4
@pytest.mark.scenario("C1")
def test_c1_cloud_listen_gemini_translate(case, thresholds, run_dir):
    """C1 纯云端旁听：中文夹具 → Gemini translate → 英文云字幕；断言方案标识/目标语言/usage，无降级回本地。"""
    l4_support.require_l4(case, needs=("l4:c1",))
    dev = l4_support.peer_output(case)
    d = run_dir / "c1"
    d.mkdir(parents=True, exist_ok=True)
    drv = AppDriver(d, config=l4_support.c1_config())
    t0_ms = l4_support.wall_ms()
    with drv:
        state = l4_support.app_permission(drv, "system_audio")
        case.notes.append(
            f"被测 app system_audio 预检：{state or 'unknown'}"
            "（e2e 身份可能误报，见 N-1346；不直接据此 SKIP）"
        )
        try:
            drv.wait_listen_ready(timeout=90)  # 采集已开（云端模式下本地引擎被推迟，事件仍表示 tap 就绪）
        except TimeoutError as e:
            l4_support.skip_if_external(drv.log, "C1 等不到采集就绪")
            l4_support.skip_if_no_audio(state, "C1 采集未就绪")
            raise AssertionError(str(e)) from e
        try:
            l4_support.wait_link_live(drv, "listen", timeout=90)
        except TimeoutError as e:
            l4_support.skip_if_external(drv.log, "C1 云端腿未进入 live")
            raise AssertionError(str(e)) from e
        time.sleep(l4_support.STARTUP_SETTLE_S)
        t_play = time.monotonic()
        l4_support.play_fixture(dev)
        try:
            subs = l4_support.wait_listen_subs(drv, 1, timeout=120)
        except TimeoutError as e:
            l4_support.skip_if_external(drv.log, "C1 未收到云字幕")
            l4_support.skip_if_no_audio(state, "C1 未收到旁听字幕")
            raise AssertionError(str(e)) from e
        l4_support.wait_translations(drv, subs, timeout=30)
        first_subtitle_ms = (time.monotonic() - t_play) * 1000
    usage = l4_support.read_usage_tables(d / "db", t0_ms)
    case.evidence["events"] = "c1/events.ndjson"

    cloud_subs = [s for s in subs if payload(s).get("scheme") == "cloud"]
    assert cloud_subs, "没有收到带 scheme=cloud 的旁听字幕（云端方案标识缺失）"
    sub = cloud_subs[0]
    translated = l4_support.translation_of(drv.log, sub)
    raw = payload(sub).get("raw") or ""
    assert raw.strip(), "云字幕原文为空"
    assert translated and translated.strip(), "云字幕译文为空"
    assert l4_support.looks_like_lang(translated, "en"), \
        f"目标语言不是英文（en）：长度 {len(translated)}，字符构成不符合英文"
    bad_scheme = [payload(s).get("scheme") for s in subs if payload(s).get("scheme") != "cloud"]
    assert bad_scheme == [], f"出现非云端方案的字幕（疑似回本地/降级）：{bad_scheme}"
    assert l4_support.degraded_events(drv.log) == [], \
        f"出现降级事件：{l4_support.degraded_events(drv.log)}"
    states = l4_support.cloud_link_states(drv.log, "listen")
    assert any(p.get("phase") == "live" for p in states), f"云端腿没有 live 相位：{states}"
    assert not any(p.get("scheme") == "local" for p in l4_support.link_states(drv.log, "listen")), \
        "同一轮旁听出现了本地腿 link_state（回本地方案）"

    cloud = usage["cloud"]
    assert cloud, "cloud_usage 没有本轮记录（云端调用次数=0）"
    row = max(cloud, key=lambda r: r.get("ts", 0))
    assert row.get("provider") == "gemini", f"usage provider 不是 gemini：{row.get('provider')}"
    assert row.get("mode") in ("translate", "live", "s2s", "s2t"), f"usage mode 异常：{row.get('mode')}"
    assert (row.get("audio_ms") or 0) > 0 or (row.get("in_tokens") or 0) > 0 \
        or (row.get("out_tokens") or 0) > 0, f"usage 计数全为 0：{row}"

    case.values["cloud_calls"] = len(cloud)
    case.values["cloud_mode"] = row.get("mode")
    case.values["cloud_audio_ms"] = sum(int(r.get("audio_ms") or 0) for r in cloud)
    case.values["cloud_in_tokens"] = sum(int(r.get("in_tokens") or 0) for r in cloud)
    case.values["cloud_out_tokens"] = sum(int(r.get("out_tokens") or 0) for r in cloud)
    case.values["gemini_model"] = l4_support.gemini_translate_model()
    case.values["first_subtitle_ms"] = round(first_subtitle_ms, 1)
    case.values["translated_len"] = len(translated)
    case.add(thresholds.judge("c1.subtitle_char_error",
                              l4_support.char_error(l4_support.M3A_DST, translated), record_only=True))
    case.add(thresholds.judge("c1.first_subtitle_ms", round(first_subtitle_ms, 1), record_only=True))
    case.notes.append("C1 走 Gemini translate 模式（已实测路径）；真实译文与参考句只做相似度记录，首跑 record_only。")
    case.notes.append("可能计费：cloud_usage 只记调用次数/音频毫秒/tokens，不估算费用。")
    assert not drv.log.find("e2e_error"), "app 报 e2e_error（看事件文件）"
