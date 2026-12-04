"""L3：M3-a（“直说 + 按键翻译”）端到端 + R2（合成声不断续）回归。

真实签名 e2e app + 真实 CoreAudio：wav 当“我的麦克风”（H3）→ 桩翻译（H4）→ 确认窗 → 发送 → 译音经 BlackHole 2ch → Python 录回 → 转写比对。
缺授权/设备/构建时由 `l3_env` SKIP 并输出缺项清单（不算失败、不算通过）。**本用例在没有授权的环境里无法执行，需授权后首次验证。**
"""

from __future__ import annotations

import json
import time

import pytest

from ptt_e2e import baseline, metrics, paths, perf, transcribe
from ptt_e2e.app_driver import AppDriver
from ptt_e2e.audio_io import Recorder, check_xruns, find_device, read_wav
from ptt_e2e.events import payload

META = json.loads((paths.GOLDEN / "m3a_zh_request.json").read_text())
SRC, DST = META["text"], META["stub_translation"]
LONG_DST = (  # R2：约 20 秒的长译文（固定文本，保证可复现）
    "Please send me the report before tomorrow's meeting starts. We also need to increase the budget by ten percent, "
    "and the main risk of this plan is the delivery date. We should confirm the progress again next Wednesday afternoon, "
    "because the customer wants to see a demo next month and the engineering team has finished the integration."
)
# R2 的输入原文：把 6 句合成中文（tests/fixtures/synthetic 那批）串成一段 ~23 秒的话，由本地 TTS 现场合成
# （Kokoro 可选、缺失时用必需模型 melo；见 `ptt_e2e/baseline.py`）。
# 必须让原文足够长：`ptt_translate::clean::clean_output` 会把“译文超过原文 4 倍 + 16 字”判为 Bad（防模型发散），
# 17 字的 M3-a 原文配 331 字译文会被正当拒绝（不是 bug，是夹具不真实）；~90 字原文才与真实中→英长度相称。
LONG_SRC = (
    "请在明天会议开始之前把报告发给我。我们需要把预算增加百分之十。这个方案的风险主要在交付时间。"
    "下周三下午我们再确认一次进度。客户希望下个月就能看到演示版本。技术团队已经完成了接口联调。"
)


def _map_file(run_dir, dst: str):
    p = run_dir / f"translate-map-{abs(hash(dst)) % 10**6}.json"
    p.write_text(json.dumps({"map": {SRC: dst}, "default": dst}, ensure_ascii=False))
    return p


def _speak_once(drv: AppDriver, rec: Recorder, wav, hold_s: float) -> dict:
    """按住 → 喂麦克风 wav → 松开 → 等确认窗；返回 confirm_request 事件。"""
    drv.action("hold_down")
    drv.log.wait_for("mic_ready", lambda e: payload(e).get("ready") is True, timeout=10)
    drv.action("mic_feed", path=str(wav))
    time.sleep(hold_s)
    drv.action("hold_up")
    return drv.log.wait_for("confirm_request", timeout=45)


def _send_and_record(drv: AppDriver, rec: Recorder, req: dict, tail_s: float = 1.5):
    """发送 → 等 ON AIR（真实出声）开始与结束 → 停止录音。

    这里等 `tray_state.on_air` 而不是 `playback`：产品只为“打断(stopped)/重播(start)”发 `playback`，
    普通一次发送的起止在 `tray_state.on_air`（前端 ON AIR 指示就读它，`spec/ipc/01` 状态栏）。
    """
    t_send = time.monotonic()
    drv.action("confirm_send")
    first = drv.log.wait_for("tray_state", lambda e: payload(e).get("on_air") is True, timeout=45, after_t_ms=req["t_ms"])
    drv.log.wait_for("tray_state", lambda e: payload(e).get("on_air") is False, timeout=90, after_t_ms=first["t_ms"])
    time.sleep(tail_s)
    return rec.stop(), t_send


@pytest.mark.l3
@pytest.mark.scenario("M3-a")
def test_m3a_press_to_translate(case, thresholds, l3_env, run_dir):
    """M3-a 按住说中文 → 确认窗（原文+桩译文）→ 发送 → 虚拟麦出译音（录回转写≈桩译文）"""
    transcribe.require_available()  # 录回转写依赖可选模型 asr_stream：缺失时 SKIP（不是 ERROR）
    bh = find_device("BlackHole 2ch", kind="input")
    wav = paths.GOLDEN / "m3a_zh_request.wav"
    x, sr = read_wav(wav)
    drv = AppDriver(run_dir / "m3a", translate_map=_map_file(run_dir, DST))
    (run_dir / "m3a").mkdir(parents=True, exist_ok=True)
    with drv, Recorder(bh) as rec:
        proc = perf.ProcessSampler(drv.proc.pid).start()
        req = _speak_once(drv, rec, wav, hold_s=len(x) / sr + 0.4)
        p = payload(req)
        # 确认窗文本：原文≈夹具、译文=桩映射（文本只留本地，报告只写相似度）
        case.add(thresholds.judge("m3a.confirm_src_error", metrics.text_error(SRC, p["raw"])))
        case.values["confirm_translation_exact"] = p["translated"] == DST
        assert p["translated"] == DST, "桩翻译未命中（确认窗译文不是桩映射）"
        recording, t_send = _send_and_record(drv, rec, req)
        latencies = drv.log_latencies()
    samples = proc.stop()
    snap = perf.record(case, thresholds, perf.snapshot(drv.log.events, acks=drv.acks,
                                                       proc_samples=samples, app_log_latencies=latencies))
    # 首字延迟（T2）：取现成的 H1 事件时间戳——`confirm_send` 动作回执 → 首个 `tray_state.on_air=true`
    # （用户点“发送”到真正出声）。不改产品代码，也不用 Python 录回起点（那含补零/启动抖动）。
    first_audio = (snap.get("latency_ms") or {}).get("confirm_to_on_air_ms")
    if first_audio is not None:
        case.values["first_audio_latency_ms"] = first_audio["first_ms"]
        verdict = thresholds.judge("m3a.first_audio_latency_ms", first_audio["first_ms"])
        case.add(verdict)
        assert verdict.status != "FAIL", (
            f"首字延迟 {first_audio['first_ms']:.0f} ms 超过阈值 {verdict.threshold:.0f} ms"
            "（confirm_send → tray_state.on_air=true）")
    else:
        case.notes.append("缺 confirm_to_on_air 事件分段（没有 confirm_send 回执或 tray_state），首字延迟未判定")
    recording.save(run_dir / "m3a" / "recorded.wav")
    check_xruns(case, recording)  # E-14：录回丢帧时结论不可信
    case.evidence["recorded"] = "m3a/recorded.wav"
    a = metrics.analyze(recording.samples, recording.rate)
    assert a.first_active_ms is not None, "录回无有声：译音没有进入 BlackHole 2ch"
    engines = drv.engines()
    assert engines.get("en") == "vctk", (
        f"朗读英文译文应走 vctk（默认英文槽），实际解析为 {engines.get('en')!r}（全部：{engines}）"
    )
    heard = transcribe.transcribe(recording.samples, recording.rate)
    case.add(thresholds.judge("m3a.recorded_text_error", metrics.text_error(DST, heard)))
    # 首字延迟：从“发送”动作到录回首个有声窗（粗值，用于标定起点；时钟为 Python monotonic，与 app 事件时钟不混用）
    ack = drv.log.find("e2e_ack", lambda e: e["data"].get("kind") == "confirm_send")
    case.values["recording_first_active_ms_from_start"] = a.first_active_ms
    case.values["recording_duration_ms"] = a.duration_ms
    case.notes.append("未覆盖 CoreAudio 麦克风采集（H3 用 wav 代替麦克风；有 BlackHole 16ch 后见 P2）。")
    if ack is None:
        case.notes.append("缺 confirm_send 的 ack 事件")
    case.evidence["events"] = "m3a/events.ndjson"


@pytest.mark.l3
@pytest.mark.scenario("R2")
def test_r2_synthesized_voice_is_continuous(case, thresholds, l3_env, run_dir):
    """R2 约 20 秒译音经虚拟麦录回：与离线合成基线差分（Kokoro 可用时），或只做可用性断言（Kokoro 缺失时）"""
    from ptt_e2e.audio_io import write_wav

    bh = find_device("BlackHole 2ch", kind="input")
    (run_dir / "r2").mkdir(parents=True, exist_ok=True)
    # 长原文由本地 TTS 现场合成：Kokoro（可选）在就用它，缺失时退回必需模型 melo；不触发 clean_output 的长度护栏。
    long_x, long_sr = baseline.synth_text(LONG_SRC)
    src_wav = run_dir / "r2" / "long_src.wav"
    write_wav(src_wav, long_x, long_sr)
    base = baseline.synth_baseline(LONG_DST)  # 差分基线：同一句译文离线直接合成；Kokoro 缺失时为 None
    drv = AppDriver(run_dir / "r2", translate_map=_map_file(run_dir, LONG_DST))
    with drv, Recorder(bh) as rec:
        proc = perf.ProcessSampler(drv.proc.pid).start()
        req = _speak_once(drv, rec, src_wav, hold_s=len(long_x) / long_sr + 0.4)
        recording, _ = _send_and_record(drv, rec, req, tail_s=2.0)
        latencies = drv.log_latencies()
        under = drv.log_stage_events("tts_underrun")
        waits = drv.log_stage_events("tts_internal_wait")
    samples = proc.stop()
    perf.record(case, thresholds, perf.snapshot(drv.log.events, acks=drv.acks,
                                                proc_samples=samples, app_log_latencies=latencies))
    recording.save(run_dir / "r2" / "recorded.wav")
    check_xruns(case, recording)  # E-14：录回丢帧时结论不可信
    case.evidence.update({"recorded": "r2/recorded.wav", "source": "r2/long_src.wav", "events": "r2/events.ndjson"})
    engines = drv.engines()
    assert engines.get("en") == "vctk", (
        f"朗读英文译文应走 vctk（默认英文槽），实际解析为 {engines.get('en')!r}（全部：{engines}）"
    )
    if base is not None:
        base_x, base_sr = base
        case.evidence["baseline"] = "r2/baseline.wav"
        write_wav(run_dir / "r2" / "baseline.wav", base_x, base_sr)
        d = metrics.diff_continuity(recording.samples, recording.rate, base_x, base_sr)
        for name, key in [("r2.extra_gaps", "extra_gaps"), ("r2.extra_longest_gap_ms", "extra_longest_gap_ms"),
                          ("r2.extra_silence_pp", "extra_silence_pp"), ("r2.extra_dips", "extra_dips")]:
            case.add(thresholds.judge(name, d.values()[key]))
        ratio = abs(d.duration_rec_ms - d.duration_base_ms) / max(d.duration_base_ms, 1)
        case.add(thresholds.judge("r2.duration_ratio", ratio))
        case.values.update(d.values())
        case.values["gap_windows_rec_ms"] = d.gap_windows_rec
        case.notes.append("基线用 Kokoro 离线合成；被测 app 的合成声可能是别的引擎/音色，差分只比连续性，不比音色。")
    else:
        # T1：Kokoro 是可选模型（delivery=optional，发布包不随包）。基线只是差分测量的辅助 artifact，
        # 不是产品必需——缺它时跳过差分判定，但仍用必需模型 melo/vctk 做可用性断言，
        # 证明 R2 要验证的东西（合成声经虚拟麦连续写出去、不欠载）没有被“干净安装”挡住。
        case.values["baseline_skipped"] = "缺可选模型 tts_fixed（Kokoro）"
        assert metrics.voiced_span_ms(long_x, long_sr) > 0, "必需模型 tts_melo 合成的 R2 输入没有有声段"
        vx, vsr = baseline.synth_vctk(LONG_DST[:80])
        assert metrics.has_audible_content(vx, vsr), "必需模型 tts_vctk 离线合成没有可听内容"
        a = metrics.analyze(recording.samples, recording.rate)
        case.values["recorded_first_active_ms"] = a.first_active_ms
        case.values["recording_duration_ms"] = a.duration_ms
        assert a.first_active_ms is not None, "录回没有有声：译音没有进入 BlackHole 2ch"
        assert metrics.has_audible_content(recording.samples, recording.rate), (
            f"录回没有可听内容（峰值 {a.peak_dbfs:.1f} / RMS {a.rms_dbfs:.1f} dBFS，"
            f"均需高于有声下限 {metrics.ACTIVE_FLOOR_DBFS:g}）")
        case.notes.append("缺可选模型 tts_fixed（Kokoro）：跳过 Kokoro 差分基线判定（它不是产品必需）；"
                          "R2 仍验证录回有声、无欠载与必需模型 melo/vctk 可用。")
    case.values["tts_underrun_log_lines"] = len(under)
    case.values["tts_internal_wait_log_lines"] = len(waits)
    # N-1046：`tts_underrun` 只记真正可听断音（waited_ms ≥ ahead_ms，设备缓冲被吃空）；
    # `tts_internal_wait` 是内部取块等待（缓冲仍有余量、听感无缺口），只记录不判定。
    case.add(thresholds.judge("r2.underruns", len(under)))
    case.values["tts_underrun_ahead_waited_ms"] = [
        [f.get("ahead_ms"), f.get("waited_ms")] for f in under
    ]
    for f in waits:
        assert int(f.get("waited_ms", 0)) < int(f.get("ahead_ms", 0)), f"内部取块等待被误记为可听断音：{f}"
