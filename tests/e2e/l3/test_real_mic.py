"""L3：真实 CoreAudio 麦克风采集（N-1044）。

前面的发言用例都用 H3（wav 代替麦克风），**没有**验证“我的麦克风”这条真实采集回路。本用例关掉 H3
（`mic_wav=None`），把 `devices.mic_uid` 指向 BlackHole 16ch，把同一段测试语音以 16 声道播放进它，
让被测 app 从真实 CoreAudio 输入流录到这段语音，再走识别 → 桩翻译 → 确认窗。

前置（只能用户点）：被测 app `同传箱E2E` 要拿到麦克风授权；未授权时用例 SKIP 并写明怎么授权（不算通过）。

播放只送往 BlackHole 16ch，不改系统默认输入/输出与音量。
"""

from __future__ import annotations

import json
import time

import pytest

from ptt_e2e import metrics, paths
from ptt_e2e.app_driver import SCHEMA_VERSION, AppDriver
from ptt_e2e.audio_io import device_uid, find_device, read_wav, resample
from ptt_e2e.events import payload

META = json.loads((paths.GOLDEN / "m3a_zh_request.json").read_text())
SRC, DST = META["text"], META["stub_translation"]
DEV = "BlackHole 16ch"


def _config(uid: str) -> dict:
    return {
        "schema_version": SCHEMA_VERSION,
        "onboarding": {"step": 6, "done": True},
        "speak": {"mode": "hold", "trigger": "hold", "confirm": True, "confirm_timeout_s": None,
                  "output": "voice", "passthrough": "off", "self_monitor": False},
        "lang": {"mine": "zh", "peer": "en"},
        # Rust 侧按 UID 选设备；名称一并写入，与设置页“简单设置”的行为一致。
        "devices": {"mic": DEV, "mic_uid": uid},
    }


def _map_file(run_dir):
    # E-08：不设 `default`——任意输入都返回固定译文的桩会让断言与输入无关。未命中就得到空译文/报错。
    p = run_dir / "translate-map-mic.json"
    p.write_text(json.dumps({"map": {SRC: DST}}, ensure_ascii=False))
    return p


def _play_16ch(samples, rate: int, device: int) -> None:
    """把单声道语音铺满设备全部声道播放（BlackHole 16ch 的输入侧镜像输出侧）。"""
    import numpy as np
    import sounddevice as sd

    info = sd.query_devices(device)
    ch, sr = int(info["max_output_channels"]), int(info["default_samplerate"])
    x = resample(samples, rate, sr).astype(np.float32)
    # 前置 0.3 s 静音：等真实输入流起来，避免首个采样块丢掉句首（H3 不受这个影响）。
    y = np.concatenate([np.zeros(int(0.3 * sr), dtype=np.float32), x])
    sd.play(np.repeat(y[:, None], ch, axis=1), sr, device=device, blocking=False)


@pytest.mark.l3
@pytest.mark.scenario("M3-mic")
def test_m3mic_real_coreaudio_microphone_capture(case, thresholds, l3_env, run_dir):
    """M3-mic 真实麦克风：不装 H3，向 BlackHole 16ch 播放测试语音，确认窗原文≈夹具、译文=桩映射"""
    dev = find_device(DEV, kind="output")
    uid = device_uid(DEV) if dev is not None else None
    if dev is None or not uid:
        case.skip_reasons = [f"{DEV} 不可见或取不到 UID（真实麦克风回路需要它）；人工项见 N-1044"]
        pytest.skip(f"{DEV} 不可见或取不到 UID：{dev}/{uid}")
    d = run_dir / "m3mic"
    d.mkdir(parents=True, exist_ok=True)
    wav = paths.GOLDEN / "m3a_zh_request.wav"
    x, sr = read_wav(wav)
    drv = AppDriver(d, config=_config(uid), mic_wav=None, translate_map=_map_file(run_dir))
    try:
        with drv:
            perm = drv.action_data("perm_state", perm="microphone").get("state")
            case.values["mic_permission"] = perm
            if perm != "granted":
                case.skip_reasons = [
                    f"被测 app「{paths.APP_NAME}」的麦克风授权 = {perm}。你只需点一次：首次按住说话时系统弹窗选“允许”，"
                    f"或系统设置 › 隐私与安全性 › 麦克风 → 打开「{paths.APP_NAME}」；授权后重跑本用例"
                ]
                pytest.skip(f"被测 app 麦克风未授权（{perm}）")

            drv.action("hold_down")
            drv.log.wait_for("mic_ready", lambda e: payload(e).get("ready") is True, timeout=20)
            _play_16ch(x, sr, dev)
            try:
                time.sleep(len(x) / sr + 0.6)
            finally:
                import sounddevice as sd
                sd.stop()
            drv.action("hold_up")
            req = drv.log.wait_for("confirm_request", timeout=45)
        p = payload(req)
        # E-08：只认**本句**的桩翻译事件。启动自测的翻译往返（固定 "Hello."）也会写 `e2e_stub_translate`，
        # 取“第一条”会把它当成这句的识别结果（曾导致 matched='miss' 的假失败）。按确认窗原文精确对应，
        # 同一原文多条时取最后一条。
        stubs = [payload(e) for e in drv.log.events if e["event"] == "e2e_stub_translate"]
        matched = [s for s in stubs if s.get("src") == p.get("raw")]
        stub_p = matched[-1] if matched else (stubs[-1] if stubs else {})
    finally:
        drv.stop()

    case.evidence["events"] = "m3mic/events.ndjson"
    case.values["stub_matched"] = stub_p.get("matched")
    assert stub_p.get("matched") == "exact", (
        f"真实麦克风采到的文本没有命中桩映射（matched={stub_p.get('matched')!r}）；"
        f"这可能意味着识别结果为空/错得太多，而不是链路正常")
    assert p["translated"] == DST, "真实麦克风采集链路没走到桩翻译（确认窗译文不是桩映射）"
    # 与 M3-a 同一句、同一 ASR：真实采集只多一段设备/时钟，字符错误率仍用同一条阈值。
    case.add(thresholds.judge("m3a.confirm_src_error", metrics.text_error(SRC, p["raw"])))
    case.values["raw_len"] = len(p["raw"])
    case.notes.append("真实 CoreAudio 麦克风（H3 关闭），语音经 BlackHole 16ch 数字回环送入，无房间声学。")


@pytest.mark.l3
@pytest.mark.scenario("M3-mic")
def test_m3mic_runtime_switch_from_blackhole_to_real_mic(case, thresholds, l3_env, run_dir):
    """M3-mic 运行时热切换麦克风：BlackHole 2ch + passthrough=auto 启动，运行时切到 BlackHole 16ch 后按住说话完整识别"""
    dev = find_device(DEV, kind="output")
    uid = device_uid(DEV) if dev is not None else None
    bh2_uid = device_uid("BlackHole 2ch")
    if dev is None or not uid or not bh2_uid:
        case.skip_reasons = [f"{DEV} 或 BlackHole 2ch 不可见/取不到 UID：{dev}/{uid}/{bh2_uid}"]
        pytest.skip(f"{DEV} 或 BlackHole 2ch 不可见")
    d = run_dir / "m3mic-switch"
    d.mkdir(parents=True, exist_ok=True)
    wav = paths.GOLDEN / "m3a_zh_request.wav"
    x, sr = read_wav(wav)
    cfg = _config(bh2_uid)
    cfg["devices"]["mic"] = "BlackHole 2ch"
    cfg["speak"]["passthrough"] = "auto"
    cfg["speak"]["self_monitor"] = True
    cfg["speak"]["incremental_asr"] = "auto"
    drv = AppDriver(d, config=cfg, mic_wav=None, translate_map=_map_file(run_dir))
    try:
        with drv:
            perm = drv.action_data("perm_state", perm="microphone").get("state")
            case.values["mic_permission"] = perm
            if perm != "granted":
                case.skip_reasons = [f"被测 app「{paths.APP_NAME}」麦克风未授权（{perm}）"]
                pytest.skip(f"被测 app 麦克风未授权（{perm}）")

            time.sleep(1.0)
            drv.action("set_mic", name=DEV, uid=uid)
            time.sleep(0.6)

            drv.action("hold_down")
            drv.log.wait_for("mic_ready", lambda e: payload(e).get("ready") is True, timeout=20)
            _play_16ch(x, sr, dev)
            try:
                time.sleep(len(x) / sr + 0.6)
            finally:
                import sounddevice as sd
                sd.stop()
            drv.action("hold_up")
            req = drv.log.wait_for("confirm_request", timeout=45)
        p = payload(req)
        stubs = [payload(e) for e in drv.log.events if e["event"] == "e2e_stub_translate"]
        matched = [s for s in stubs if s.get("src") == p.get("raw")]
        stub_p = matched[-1] if matched else (stubs[-1] if stubs else {})
    finally:
        drv.stop()

    case.evidence["events"] = "m3mic-switch/events.ndjson"
    assert stub_p.get("matched") == "exact", f"热切换麦克风后识别未命中桩映射：{stub_p!r}"
    assert p["translated"] == DST
    case.add(thresholds.judge("m3a.confirm_src_error", metrics.text_error(SRC, p["raw"])))
    case.values["raw_len"] = len(p["raw"])
