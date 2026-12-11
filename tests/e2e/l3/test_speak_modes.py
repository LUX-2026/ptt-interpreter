"""L3：模式 A 原声直通（M3-b）、不翻译/直通（M5）、模式 B 全自动（M4）。

真实签名 e2e app + 真实 CoreAudio：H3 wav 当“我的麦克风”→ 直通/翻译 → 译音或原声经 BlackHole 2ch → Python 录回 → 转写/相关/断续比对。
每条用例都采集性能快照（`ptt_e2e/perf.py`）：CPU/内存 + 事件流流水线延迟；性能项只记录不判定。
缺授权/设备/构建时由 `l3_env` SKIP 并输出缺项清单（不算失败、不算通过）。
"""

from __future__ import annotations

import json
import time

import pytest

from ptt_e2e import metrics, paths, perf, transcribe
from ptt_e2e.app_driver import M3B_CONFIG, M4_CONFIG, M5_CONFIG, AppDriver
from ptt_e2e.audio_io import Recorder, check_xruns, find_device, read_wav, resample
from ptt_e2e.config import M4B_MIN_VOICED_RATIO
from ptt_e2e.events import payload

EXPECTED = {e["file"]: e for e in json.loads((paths.SYNTHETIC / "expected.json").read_text())}
# 桩译文：M3-b/M5 不该命中（只在真的调了翻译时才写 `e2e_stub_translate`）；M4-a 的三句中文都用同一句英文。
STUB_DEFAULT = "Thank you. The meeting will start soon."
# M4-b（E-04）录回有声时长 / 夹具源句有声时长 的下限由 `ptt_e2e.config` 提供（R-04：L1 与 L3 同一常量，
# 不再两侧各写一份）。0.6 的实测依据见 `tests/e2e/README.md` §9：20 轮比值 0.688–0.906，取 0.8 会红 12 轮
# （识别错词被 Kokoro 当 OOV 跳过，属 N-1057 模型天花板，正是 CER 0.50 容忍的那部分偏差）。


def _map_file(run_dir, dst: str = STUB_DEFAULT):
    p = run_dir / f"translate-map-{abs(hash(dst)) % 10**6}.json"
    p.write_text(json.dumps({"default": dst}, ensure_ascii=False))
    return p


def _corr_active(recording, x, sr: int) -> float:
    """录回与原声的相关：两边各从“首个有声窗”起截同样长度再比。

    录回里含开关麦的首尾静音（长度与原声不等），整段直接比会被静音稀释到 0.9 以下；
    截到各自的有声区间比的是“听到的是不是同一段声音”，不是“录了多长”。
    """
    rec = resample(recording.samples, recording.rate, sr)
    ar, ax = metrics.analyze(rec, sr), metrics.analyze(x, sr)
    if ar.first_active_ms is None or ax.first_active_ms is None:
        return 0.0
    a0, b0 = ar.first_active_ms * sr // 1000, ax.first_active_ms * sr // 1000
    n = min(len(rec) - a0, len(x) - b0)
    return metrics.correlation(rec[a0:a0 + n], x[b0:b0 + n], rate=sr)


def _speak_chain(case_log, name: str) -> list[dict]:  # noqa: ANN001
    """本链路（speak）的事件。环境里可能有旁听链的真人声音/其它应用的系统声音，不能拿全局计数当“我没说话”。"""
    return [e for e in case_log.events if e["event"] == name and payload(e).get("chain") == "speak"]


def _stub_hits_for(log, text: str) -> list[dict]:  # noqa: ANN001
    """桩翻译里 `src` 与本用例送入文本相似的调用（相似阈值 0.5，只用来排除环境里的旁听句）。"""
    return [e for e in log.events
            if e["event"] == "e2e_stub_translate"
            and metrics.text_error(text, str(payload(e).get("src", ""))) <= 0.5]


def _passthrough_not_passing(log) -> list[dict]:  # noqa: ANN001
    """直通被暂停/关闭的事件。产品只在**变化**时发 `passthrough_state`；初始态就是 `passing` 时没有该事件，
    所以“没有非 passing 事件”+ `mic_voiced` 上沿 + 录回相关度高，三者一起证明直通真的在送原声。"""
    return [e for e in log.events
            if e["event"] == "passthrough_state" and payload(e).get("state") != "passing"]


def _rec_ms(rec: Recorder) -> int:
    """录音起点到当前已录时长（ms）：作为“之后发生的出声”的时间基线。"""
    return len(rec.peek()) * 1000 // rec.rate


def _wait_playback(rec: Recorder, since_ms: int, timeout: float = 90.0) -> int:
    """等 `since_ms` 之后的一段出声播完：先等到有声，再连续静音 ≥ 400 ms；返回结束时刻（相对录音起点的 ms）。

    录的是 BlackHole 2ch 输入端。模式 B 下直通被暂停（`paused/live`），这里的有声只可能来自 app 写入的译音，
    所以“有声→静音”就是一次出声的真实起止——不用固定 sleep 蒙时序。
    模式 B 的 live 句不走状态机 `Outputting`（`speak::pump_live_play` 直接排队播放），`tray_state.on_air` 恒为 false，不能拿它当出声信号。
    """
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        a = metrics.analyze(rec.peek(), rec.rate)
        if a.last_active_ms is not None and a.last_active_ms > since_ms and a.duration_ms - a.last_active_ms >= 400:
            return a.last_active_ms
        time.sleep(0.1)
    raise TimeoutError(f"{timeout}s 内没等到 {since_ms}ms 之后的一次完整出声（虚拟麦没有新音频）")


def _passthrough_run(case, thresholds, l3_env, run_dir, *, cfg: dict, wav_name: str, sub: str):
    """直通类用例（M3-b / M5-a）：不按发言键，喂 wav → 等麦克风电平检出有声 → 录满整句 → 相关/断续/无翻译。

    `mic_voiced` 是麦克风帧被电平计检出“有人声”的边沿（H1 白名单内）；用它确认麦克风泵已起来、且原声在流动，
    比固定 sleep 可靠。录停在“首个有声边沿 + 素材时长 + 1.5 s”，确保整句都录到。
    """
    bh = find_device("BlackHole 2ch", kind="input")
    src = paths.SYNTHETIC / wav_name
    x, sr = read_wav(src)
    d = run_dir / sub
    d.mkdir(parents=True, exist_ok=True)
    drv = AppDriver(d, config=cfg, translate_map=_map_file(d))
    proc = None
    with drv, Recorder(bh) as rec:
        proc = perf.ProcessSampler(drv.proc.pid).start()
        ack = drv.action("mic_feed", path=str(src))
        drv.log.wait_for("mic_voiced", lambda e: payload(e).get("voiced") is True, timeout=20, after_t_ms=ack["t_ms"])
        time.sleep(len(x) / sr + 1.5)
        recording, stats, latencies = rec.stop(), drv.log_stats(), drv.log_latencies()
    samples = proc.stop()
    snap = perf.record(case, thresholds, perf.snapshot(drv.log.events, acks=drv.acks,
                                                       proc_samples=samples, app_log_latencies=latencies))
    recording.save(d / "recorded.wav")
    check_xruns(case, recording)  # E-14：录回丢帧时结论不可信
    case.evidence.update({"recorded": f"{sub}/recorded.wav", "source": f"tests/fixtures/synthetic/{wav_name}",
                          "events": f"{sub}/events.ndjson"})
    case.values["recording_duration_ms"] = metrics.analyze(recording.samples, recording.rate).duration_ms
    case.values["passthrough_paused"] = [payload(e).get("reason") for e in _passthrough_not_passing(drv.log)]
    return recording, x, sr, drv.log, stats, snap


@pytest.mark.l3
@pytest.mark.scenario("M3-b")
def test_m3b_english_without_speak_key_passes_original_voice(case, thresholds, l3_env, run_dir):
    """M3-b 模式 A 不按发言键说英文 → 虚拟麦出原声（相关≥0.9、未被翻译、无确认窗）"""
    recording, x, sr, log, stats, snap = _passthrough_run(
        case, thresholds, l3_env, run_dir, cfg=M3B_CONFIG, wav_name="en_0_A.wav", sub="m3b")
    corr = _corr_active(recording, x, sr)
    case.add(thresholds.judge("m3b.correlation", corr))
    case.values["correlation"] = round(corr, 4)
    assert corr >= 0.9, f"录回与原声相关系数 {corr:.3f} < 0.9：原声没有直通进虚拟麦"
    assert _passthrough_not_passing(log) == [], "直通被暂停/关闭，却仍期望原声进虚拟麦"
    assert log.count("mic_ready") == 0, "未按发言键却启动了发言采集（mic_ready）"
    assert _speak_chain(log, "pipeline_stage") == [], "未按发言键却走了发言流水线"
    assert not _speak_chain(log, "subtitle_final"), "直通不应产生发言字幕"
    assert _stub_hits_for(log, EXPECTED["en_0_A.wav"]["text"]) == [], \
        "未按发言键却把送入的话送去了翻译（桩翻译被命中）"
    assert log.count("confirm_request") == 0, "未按发言键却弹出了确认窗"
    case.notes.append("直通配置用 `passthrough=on`：本机默认输出是内置扬声器，`auto` 会按设备风险暂停（speaker_output），"
                      "这里是测直通路径本身；输出设备为耳机类时 `auto` 也会走到 passing。")
    case.notes.append("未覆盖 CoreAudio 麦克风采集（H3 用 wav 代替麦克风）。")
    case.notes.append("直通语义：speak.mode=hold 且未按键 → 原声直通进虚拟麦，不经 ASR/翻译。")


@pytest.mark.l3
@pytest.mark.scenario("M5-a")
def test_m5a_off_mode_passthrough_is_original_and_continuous(case, thresholds, l3_env, run_dir):
    """M5-a 模式 off + passthrough=on → 录回≈原声、无断续、不出译音"""
    recording, x, sr, log, stats, snap = _passthrough_run(
        case, thresholds, l3_env, run_dir, cfg=M5_CONFIG, wav_name="en_2_C.wav", sub="m5a")
    corr = _corr_active(recording, x, sr)
    case.add(thresholds.judge("m5.correlation", corr))
    case.values["correlation"] = round(corr, 4)
    assert corr >= 0.9, f"录回与原声相关系数 {corr:.3f} < 0.9：原声没有直通进虚拟麦"
    assert _passthrough_not_passing(log) == [], "直通被暂停/关闭，却仍期望原声进虚拟麦"
    # 模式 off 的正向证据用 `tray_state.speak_mode`（启动即发、三处 UI 共用的同一状态源），
    # 因为 `speak_mode_state` 只在有效模式/确认窗变化时发，配置本来就是 off 时整场没有该事件。
    seen_modes = {payload(e).get("speak_mode") for e in log.events if e["event"] == "tray_state"}
    assert "off" in seen_modes, f"tray_state.speak_mode 从未出现 off（取到：{seen_modes}），无法证明模式是 off"
    modes = {payload(e).get("mode") for e in log.events if e["event"] == "speak_mode_state"}
    assert modes <= {"off"}, f"发言模式不应离开 off：{modes}"
    d = metrics.diff_continuity(recording.samples, recording.rate, x, sr)
    for name, key in (("m5.extra_gaps", "extra_gaps"), ("m5.extra_longest_gap_ms", "extra_longest_gap_ms"),
                      ("m5.extra_silence_pp", "extra_silence_pp")):
        case.add(thresholds.judge(name, d.values()[key]))
    case.values.update(d.values())
    case.values["gap_windows_rec_ms"] = d.gap_windows_rec
    assert log.count("mic_ready") == 0, "模式 off 不应启动发言采集"
    assert _speak_chain(log, "pipeline_stage") == [], "模式 off 不应走发言流水线"
    assert not _speak_chain(log, "subtitle_final"), "模式 off 不应产生发言字幕"
    assert _stub_hits_for(log, EXPECTED["en_2_C.wav"]["text"]) == [], "模式 off 不应把送入的话送去翻译"
    assert log.count("confirm_request") == 0, "模式 off 不应弹确认窗"
    assert not [s for s in stats if s.startswith("latency_speak_translate")], "模式 off 出现了翻译打点"
    case.notes.append("passthrough 配置为 `on`（本机默认输出是内置扬声器，`auto` 会按设备风险暂停）。")
    case.notes.append("未覆盖 CoreAudio 麦克风采集（H3 用 wav 代替麦克风）。")


@pytest.mark.l3
@pytest.mark.scenario("M5-b")
def test_m5b_speak_key_is_ignored_in_off_mode(case, thresholds, l3_env, run_dir):
    """M5-b 模式 off 按住发言键 → 无状态变化、无 confirm_request、无采集/翻译"""
    d = run_dir / "m5b"
    d.mkdir(parents=True, exist_ok=True)
    drv = AppDriver(d, config=M5_CONFIG, translate_map=_map_file(d))
    samples = []
    with drv:
        proc = perf.ProcessSampler(drv.proc.pid).start()
        time.sleep(1.5)  # 等启动期事件（模式态等）落完，再取“按下前”基线
        before = {k: v for k, v in _event_counts(drv.log).items()}
        ack = drv.action("hold_down")
        time.sleep(1.0)
        drv.action("hold_up")
        time.sleep(1.0)
        after = _event_counts(drv.log)
        stats, latencies = drv.log_stats(), drv.log_latencies()
        samples = proc.stop()
    snap = perf.record(case, thresholds, perf.snapshot(drv.log.events, acks=drv.acks,
                                                       proc_samples=samples, app_log_latencies=latencies))
    case.evidence["events"] = "m5b/events.ndjson"
    # E-09：先做正向检查，证明事件/控制通道本身是活的；否则下面的“无事件”断言在通道整体失效时也会真空成立。
    assert ack is not None, "H2 控制通道没有回执（按键注入未生效），后面的“无事件”不能说明任何事"
    assert drv.log.count("e2e_ready") >= 1, "事件通道没有任何 e2e_ready，否定断言无意义"
    t0 = ack["t_ms"]
    # 模式 off 的正向证据用 `tray_state.speak_mode`：该事件启动即发，且是字幕条/原生菜单/悬浮球三处共用的同一状态源。
    # `speak_mode_state` 只在有效模式或确认窗秒数变化时发，配置本来就是 off 时整场没有该事件，不能拿它当“模式是 off”的前提。
    pre_modes = {payload(e).get("speak_mode") for e in drv.log.events
                 if e["event"] == "tray_state" and e["t_ms"] < t0}
    assert "off" in pre_modes, f"按键前 tray_state.speak_mode 里没有 off（取到：{pre_modes}），无法证明模式停在 off"
    modes = {payload(e).get("mode") for e in drv.log.events if e["event"] == "speak_mode_state"}
    for name in ("confirm_request", "mic_ready", "subtitle_draft", "subtitle_final", "e2e_stub_translate"):
        assert _count_after(drv.log, name, t0) == 0, f"模式 off 按发言键后出现了 {name}"
    assert after.get("speak_mode_state", 0) <= before.get("speak_mode_state", 0), "按发言键改变了发言模式状态"
    assert modes <= {"off"}, f"发言模式不应离开 off：{modes}"
    assert not [s for s in stats if s.startswith("latency_speak_translate")], "模式 off 按发言键触发了翻译"
    on_air = [e for e in drv.log.events if e["event"] == "tray_state" and payload(e).get("on_air") is True
              and e["t_ms"] >= t0]
    assert on_air == [], "模式 off 按发言键不应有任何出声"
    case.notes.append("动作走 H2（与热键同一内部入口 speak_press/release）；模式 off 下有效 trigger=Off，按键被忽略。")


def _event_counts(log) -> dict[str, int]:  # noqa: ANN001
    out: dict[str, int] = {}
    for e in log.events:
        out[e["event"]] = out.get(e["event"], 0) + 1
    return out


def _count_after(log, name: str, t_ms: float) -> int:  # noqa: ANN001
    return sum(1 for e in log.events if e["event"] == name and e["t_ms"] >= t_ms)


@pytest.mark.l3
@pytest.mark.scenario("M4-a")
def test_m4a_auto_mode_translates_each_chinese_sentence_without_confirm(case, thresholds, l3_env, run_dir):
    """M4-a 模式 B 连说 3 句中文 → 每句自动出译音、无确认窗"""
    bh = find_device("BlackHole 2ch", kind="input")
    d = run_dir / "m4a"
    d.mkdir(parents=True, exist_ok=True)
    drv = AppDriver(d, config=M4_CONFIG, translate_map=_map_file(d))
    cycles: list[dict] = []
    with drv, Recorder(bh) as rec:
        proc = perf.ProcessSampler(drv.proc.pid).start()
        # 模式 B 的连续监听在启动时由 `live_started`→`SessionStart` 自动开启；喂入的帧会排队，等麦克风泵起来再按真实时钟播放。
        # 一句一句喂：等上一句的译音在虚拟麦里播完（有声→静音），再喂下一句，避免两句话被 VAD 并成一句。
        for name in ("zh_0_A.wav", "zh_1_B.wav", "zh_2_C.wav"):
            since = _rec_ms(rec)
            ack = drv.action("mic_feed", path=str(paths.SYNTHETIC / name))
            end = _wait_playback(rec, since)
            cycles.append({"file": name, "feed": ack["t_ms"], "end_ms": end})
        recording, latencies = rec.stop(), drv.log_latencies()
    samples = proc.stop()
    snap = perf.record(case, thresholds, perf.snapshot(drv.log.events, acks=drv.acks,
                                                       proc_samples=samples, app_log_latencies=latencies))
    recording.save(d / "recorded.wav")
    check_xruns(case, recording)  # E-14：录回丢帧时结论不可信
    case.evidence.update({"recorded": "m4a/recorded.wav", "events": "m4a/events.ndjson"})
    # 出声证据：app 逐 utt 写入虚拟麦的首块（`latency_speak_vmic_first_write`，只含数字与 utt）+ 录回里三次独立的“有声→静音”。
    writes = drv.log_stage_events("latency_speak_vmic_first_write")
    utts = sorted({int(f["utt"]) for f in writes if isinstance(f.get("utt"), int)})
    case.add(thresholds.judge("m4a.min_outputs", len(utts)))
    case.values["playback_cycles"] = len(cycles)
    case.values["vmic_first_write_utts"] = utts
    missed = [n for n in ("zh_0_A.wav", "zh_1_B.wav", "zh_2_C.wav") if not _stub_hits_for(drv.log, EXPECTED[n]["text"])]
    case.values["translated_sentences"] = 3 - len(missed)
    assert len(utts) >= 3, f"3 句中文只产生了 {len(utts)} 次虚拟麦出声（utt={utts}）"
    assert len(cycles) == 3, f"录回里只观察到 {len(cycles)} 次完整出声"
    assert drv.log.count("confirm_request") == 0, "模式 B 无确认窗，却弹出了 confirm_request"
    # 环境里可能有旁听链在翻译别的声音：只认与本用例三句中文相似的桩翻译调用。
    assert not missed, f"这些句子没有走到翻译：{missed}"
    # 模式 auto 的正向证据：`tray_state.speak_mode` 启动即发，且是三处 UI 共用的同一状态源；
    # 只在有效模式/确认窗变化时才发的 `speak_mode_state` 启不来这条证据（配置就是 auto 时可能整场没有该事件）。
    seen_modes = {payload(e).get("speak_mode") for e in drv.log.events if e["event"] == "tray_state"}
    assert "auto" in seen_modes, f"tray_state.speak_mode 从未出现 auto（取到：{seen_modes}），无法证明模式是 auto"
    modes = {payload(e).get("mode") for e in drv.log.events if e["event"] == "speak_mode_state"}
    assert modes <= {"auto"}, f"发言模式不是 auto：{modes}"
    case.notes.append("出声判定：live 句不经状态机 Outputting，`tray_state.on_air` 恒 false；改用逐 utt 的虚拟麦首写打点 + 录回有声段。")
    case.notes.append("未覆盖 CoreAudio 麦克风采集（H3 用 wav 代替麦克风）。")
    case.notes.append("模式 B 下直通强制暂停（passthrough_state=paused/live）由 L2 `e2e_wiring_modes` 覆盖。")


@pytest.mark.l3
@pytest.mark.scenario("M4-b")
def test_m4b_auto_mode_english_skips_translation(case, thresholds, l3_env, run_dir):
    """M4-b 模式 B 说英文句 → 不调翻译（无 latency_speak_translate*）、译音≈原句"""
    transcribe.require_available()  # 录回转写依赖推荐包模型 asr_stream：缺失时 SKIP（不是 ERROR）
    bh = find_device("BlackHole 2ch", kind="input")
    name = "en_3_A.wav"
    src = paths.SYNTHETIC / name
    text = EXPECTED[name]["text"]
    d = run_dir / "m4b"
    d.mkdir(parents=True, exist_ok=True)
    drv = AppDriver(d, config=M4_CONFIG, translate_map=_map_file(d))
    with drv, Recorder(bh) as rec:
        proc = perf.ProcessSampler(drv.proc.pid).start()
        since = _rec_ms(rec)
        drv.action("mic_feed", path=str(src))
        _wait_playback(rec, since)
        recording, latencies = rec.stop(), drv.log_latencies()
    samples = proc.stop()
    snap = perf.record(case, thresholds, perf.snapshot(drv.log.events, acks=drv.acks,
                                                       proc_samples=samples, app_log_latencies=latencies))
    recording.save(d / "recorded.wav")
    case.evidence.update({"recorded": "m4b/recorded.wav", "events": "m4b/events.ndjson"})
    writes = drv.log_stage_events("latency_speak_vmic_first_write")
    case.values["vmic_first_writes"] = len(writes)
    assert _stub_hits_for(drv.log, text) == [], "英文句已是目标语言，却调用了翻译（桩翻译）"
    translate_stages = [s for s in latencies if s.startswith("latency_speak_translate")]
    assert translate_stages == [], f"英文句出现了翻译打点：{translate_stages}"
    assert writes, "英文句没有写入虚拟麦（模式 B 应以合成声发出原句）"
    a = metrics.analyze(recording.samples, recording.rate)
    assert a.first_active_ms is not None, "英文句没有出声（模式 B 应以合成声发出原句）"
    # E-04：引擎无关的强制断言（不依赖转写文本），抓 CER 可能漏判的“截断/静音/只播了一小段”。
    src_x, src_sr = read_wav(src)
    src_voiced_ms = metrics.voiced_span_ms(src_x, src_sr)
    rec_voiced_ms = metrics.voiced_span_ms(recording.samples, recording.rate)
    case.values["source_voiced_ms"] = src_voiced_ms
    case.values["recorded_voiced_ms"] = rec_voiced_ms
    case.values["recorded_voiced_ratio"] = round(rec_voiced_ms / src_voiced_ms, 3) if src_voiced_ms else 0.0
    assert src_voiced_ms > 0, "夹具 wav 没有有声段，时长覆盖判定没有依据"
    assert metrics.has_audible_content(recording.samples, recording.rate), (
        f"录回没有可听内容（峰值 {a.peak_dbfs:.1f} / RMS {a.rms_dbfs:.1f} dBFS，"
        f"均需高于有声下限 {metrics.ACTIVE_FLOOR_DBFS:g}）：合成声没有进虚拟麦")
    assert rec_voiced_ms >= src_voiced_ms * M4B_MIN_VOICED_RATIO, (
        f"录回有声时长 {rec_voiced_ms} ms < 夹具源句 {src_voiced_ms} ms × {M4B_MIN_VOICED_RATIO}："
        "播放被截断/只播了一小段")
    # R-02：`voiced_span_ms` 只量“首个有声 → 最后一个有声”的跨度，**中间被挖掉一段静音时跨度几乎不变**
    # （首尾仍在原处），上面那条时长比抓不到。这里补句内静音占比：中间一段没播出来 → 占比上升 → 必红。
    # 20 轮基线该值 0.0345–0.0455（TTS 句内自然停顿），阈值 0.06（max + 3σ），见 thresholds.toml。
    silence = metrics.silence_ratio(a)
    case.values["recorded_silence_ratio"] = round(silence, 4)
    case.add(thresholds.judge("m4b.recorded_silence_ratio", silence))
    heard = transcribe.transcribe(recording.samples, recording.rate)
    # 口径（N-1049）：词级 WER 在 9 词短句上被 ASR 分词/前缀行为主导（原始夹具即 0.333，两次近似相同的
    # 录回 0.333/0.667），改用字符错误率 CER；WER 只留作诊断值，不判定。
    case.values["recorded_wer"] = metrics.text_error(text, heard)
    case.add(thresholds.judge("m4b.recorded_char_error", metrics.cer(text, heard)))
    case.values["recording_first_active_ms_from_start"] = a.first_active_ms
    case.notes.append("同模型自证：转写用与 app 同一套本地模型，只能发现丢字/截断/断续等管线破坏。")
    case.notes.append("播完程度分两条互补断言：有声跨度比（抓首/尾截断）与句内静音占比（抓中间挖洞）；"
                      "`voiced_span_ms` 只看首尾跨度，中间静音不会让跨度变小，必须由静音占比补位（R-02）。")
    case.notes.append("出声判定：live 句不经状态机 Outputting，`tray_state.on_air` 恒 false；用虚拟麦首写打点 + 录回有声段。")
