"""L3：M1（只旁听出字幕）与 M2（旁听 + 朗读）端到端。

真实签名 e2e app + 真实 CoreAudio：Python 向**系统默认输出**（非 BlackHole；可用 `PTT_E2E_PEER_OUT`
按设备名子串覆盖）播放夹具语音当“对方说话”，系统声音 tap 抓取 → 本地 VAD/识别 → 桩翻译（H4）→
`subtitle_final`；M2 另把译文朗读写到 `PTT_E2E_TTS_OUT`
（钩子 H7；用例把朗读写到 BlackHole 2ch——平台写入端只接受 2 声道）再从它的输入端录回、转写比对。
产品规则禁止普通构建把朗读送到虚拟/非耳机输出（会被暂停并提示 E_DEVICE_SAME），H7 只存在于 e2e 测试 app。

前置：e2e app 必须先获得“屏幕与系统音频录制”授权（`bash scripts/e2e-doctor.sh` 的授权清单；
未授权时 tap 收不到帧，用例会以明确文案失败而不是假通过）。缺设备/构建时由 `l3_env` SKIP。
"""

from __future__ import annotations

import json
import os
import re
import time

import pytest

from ptt_e2e import metrics, models, paths, perf, transcribe
from ptt_e2e.app_driver import SCHEMA_VERSION, AppDriver
from ptt_e2e.audio_io import (
    NO_PEER_OUTPUT_SKIP,
    PEER_OUT_ENV,
    Recorder,
    check_xruns,
    choose_peer_output,
    default_output_index,
    find_device,
    play,
    read_wav,
    resample,
)
from ptt_e2e.events import payload

EXPECTED = json.loads((paths.SYNTHETIC / "expected.json").read_text())
# 前 6 句夹具（zh_0_A…zh_5_C，**全为中文**，说话人 A/B/C）：M1-a/M2-a 取这一段；M1-b/M2-b 另取 en_* 句。
SENTENCES = EXPECTED[:6]
# 桩译文：中文原文 → 英文译文，英文原文 → 中文译文（固定文本，零网络零 Key）。
STUB = {
    "zh_0_A.wav": "Please send me the report before the meeting starts tomorrow.",
    "zh_1_B.wav": "We need to increase the budget by ten percent.",
    "zh_2_C.wav": "The main risk of this plan is the delivery time.",
    "zh_3_A.wav": "We should confirm the progress again next Wednesday afternoon.",
    "zh_4_B.wav": "The customer hopes to see the demo version next month.",
    "zh_5_C.wav": "The technical team has finished the interface integration.",
    "en_0_A.wav": "请在明天会议开始之前把报告发给我。",
    "en_1_B.wav": "我们需要把预算增加百分之十。",
    "en_2_C.wav": "这个方案的风险主要在交付日期。",
}
STUB_DEFAULT = "Thank you. The meeting will start soon."
# N-1126 起的默认槽（推荐包成员，目录名从 spec/models-manifest.json 取）；Kokoro 不在计划内，不参与 M2 的前置判断。
MELO_DIR = models.by_id("tts_melo").name
VCTK_DIR = models.by_id("tts_vctk").name
# 被测 app 启动后必须等**旁听链路就绪**（`listen_ready`：采集已开、VAD/识别/草稿引擎已装载、分段器已装好）
# 再播放。此前只有 `e2e_ready`（进程/控制通道就绪），实测之后立即播放会丢首句开头约 2 秒，故固定留 4 秒余量。
# N-1056 修好冷启动（先开采集、装载期的声音进缓冲再补喂）后，这里只保留 0.5 秒抖动余量：
# 首句若再被丢开头，M1-a/M1-b 的原文相似度会直接掉下来（这也是该卡的回归测点）。
STARTUP_SETTLE_S = 0.5


def _base_config(**listen) -> dict:
    """M1/M2 种子：向导完成（旁听随启动常开）；发言不介入（mode=off）；中↔英；不出自听。"""
    cfg = {
        "schema_version": SCHEMA_VERSION,
        "onboarding": {"step": 6, "done": True},
        "listen": {"enabled": True, "output": "subtitle", **listen},
        "speak": {"mode": "off", "trigger": "hold", "confirm": True, "confirm_timeout_s": None,
                  "output": "voice", "passthrough": "on", "self_monitor": False},
        "lang": {"mine": "zh", "peer": "en"},
        "subtitle": {"enabled": True},
    }
    return cfg


def _map_file(run_dir, extra: dict[str, str] | None = None):
    # H4 的映射键是**源文**（app 侧 `e2e_hooks::normalize` 去空白/标点/小写），不是文件名。
    m = {e["text"]: STUB.get(e["file"], STUB_DEFAULT) for e in EXPECTED}
    if extra:
        m.update(extra)
    p = run_dir / f"translate-map-{abs(hash(str(m))) % 10**6}.json"
    p.write_text(json.dumps({"map": m, "default": STUB_DEFAULT}, ensure_ascii=False))
    return p


def _peer_output(case) -> int:  # noqa: ANN001
    """“对方说话”的播放设备：`PTT_E2E_PEER_OUT` > 系统默认输出 > 旧回退（均排除 BlackHole）。

    tap 的聚合设备主设备是**当前系统默认输出**（`crates/platform-macos/src/coreaudio.rs` 的
    `default_output_device()` → `build_aggregate_dict`），所以静音跑 M1/M2 要先把默认输出切到耳机；
    选中的设备名与来源写进 `case.notes`，便于排查“为什么没录到”。规则与单测见
    `ptt_e2e.audio_io.choose_peer_output` / `tests/e2e/l1/test_peer_output.py`。
    """
    import sounddevice as sd
    choice = choose_peer_output(sd.query_devices(), default_output_index(), os.environ.get(PEER_OUT_ENV))
    if choice is None:
        pytest.skip(NO_PEER_OUTPUT_SKIP)
    case.notes.append(f"对方语音播放设备：{choice.name}（来源：{choice.source}）")
    case.notes.extend(choice.notes)
    return choice.index


def _play_file(dev: int, entry: dict) -> None:
    x, sr = read_wav(paths.SYNTHETIC / entry["file"])
    play(resample(x, sr, 48_000), 48_000, dev)  # 夹具 24 kHz；统一到 48 kHz 播放，避免设备不支持 24 kHz


def _listen_subs(log) -> list[dict]:  # noqa: ANN001
    return [e for e in log.events if e["event"] == "subtitle_final" and payload(e).get("chain") == "listen"]


def _wait_subs(drv: AppDriver, n: int, timeout: float = 90.0) -> list[dict]:
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        subs = _listen_subs(drv.log)
        if len(subs) >= n:
            return subs
        time.sleep(0.1)
    subs = _listen_subs(drv.log)
    raise AssertionError(
        f"{timeout:.0f}s 内只收到 {len(subs)}/{n} 条旁听字幕。最常见原因：e2e app 没有“屏幕与系统音频录制”授权"
        "（系统设置 › 隐私与安全性 › 屏幕与系统音频录制 → 打开 同传箱E2E），或对方语音播放设备被静音。"
        f"事件总数 {len(drv.log.events)}：{sorted({e['event'] for e in drv.log.events})}"
    )


def _translation_of(log, sub: dict):  # noqa: ANN001
    """一条字幕的译文：`subtitle_final.translated`，或之后补发的 `subtitle_patch{field=translated}`。"""
    p = payload(sub)
    if p.get("translated") is not None:
        return p["translated"]
    for e in log.events:
        q = payload(e)
        if (e["event"] == "subtitle_patch" and q.get("utt_id") == p.get("utt_id")
                and q.get("field") == "translated"):
            return q.get("text")
    return None


def _wait_translations(drv: AppDriver, subs: list[dict], timeout: float = 15.0) -> None:
    """等这批准字幕的译文补齐（译文可能晚于原文事件，经 `subtitle_patch` 补发）。"""
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if all(_translation_of(drv.log, s) is not None for s in subs):
            return
        time.sleep(0.1)


_CN_DIGIT = {"零": 0, "一": 1, "二": 2, "两": 2, "三": 3, "四": 4,
             "五": 5, "六": 6, "七": 7, "八": 8, "九": 9}
_CN_PCT = re.compile(r"百分之([零一二两三四五六七八九十百]+)")


def _cn_to_int(chars: str) -> int | None:
    """中文数字（覆盖 十/二十/三十五/一百/一百零五/两百，≤ 千位）→ int；无法解析返回 None。"""
    total = num = 0
    for ch in chars:
        if ch in _CN_DIGIT:
            num = _CN_DIGIT[ch]
        elif ch == "十":
            total += (num or 1) * 10
            num = 0
        elif ch == "百":
            total += (num or 1) * 100
            num = 0
        else:
            return None
    return total + num


def _norm_itn(s: str) -> str:
    """把「百分之<中文数字>」归一为「<阿拉伯数字>%」再比较（比较时标点会再被归一掉）。

    `listen.use_itn` 默认开，SenseVoice 会把「百分之十」输出成「10%」；夹具参考文本
    （expected.json）仍是中文数字。不做等价归一，默认配置下的**正确输出**会被 CER 判错
    （实测 0.3077 > 阈值 0.17，2026-11-28 M1-a 取证）。
    """
    def repl(m: re.Match[str]) -> str:
        v = _cn_to_int(m.group(1))
        return f"{v}%" if v is not None else m.group(0)

    return _CN_PCT.sub(repl, s)


def _best_match(subs: list[dict], text: str) -> tuple[dict, float]:
    """在已收到的字幕里找与本句最相似的一条（并列时取最早）。"""
    best, err = subs[0], 1e9
    ref = _norm_itn(text)
    for s in subs:
        e = metrics.text_error(ref, _norm_itn(str(payload(s).get("raw", ""))))
        if e < err:
            best, err = s, e
    return best, err


def _stub_hit(log, raw: str | None) -> dict | None:
    """某句原文对应的最后一条桩翻译事件（`matched` ∈ exact|fuzzy|default|miss）。

    H4 的键是“源文”，用例按字幕实际 `raw` 反查，避免把启动期或环境声的桩事件算进来。
    """
    hits = [payload(e) for e in log.events
            if e["event"] == "e2e_stub_translate" and payload(e).get("src") == raw]
    return hits[-1] if hits else None


@pytest.mark.l3
@pytest.mark.scenario("M1-a")
def test_m1a_listen_subtitles_without_any_setup(case, thresholds, l3_env, run_dir):
    """M1-a 零配置旁听：6 句中文依次播放 → 自动出字幕（原文 CER/WER≤阈值、译文=桩映射、句尾→字幕延迟≤阈值）。

    语言按素材对齐：`lang {mine: en, peer: zh}`（对方中文 → 译文英文），旁听识别固定 zh。
    """
    dev = _peer_output(case)
    d = run_dir / "m1a"
    d.mkdir(parents=True, exist_ok=True)
    cfg = _base_config()
    # 素材全为中文：对方语言必须是 zh（旁听识别按 `lang.peer` 固定语种）。否则固定 en 的
    # SenseVoice 会把个别中文句解码塌缩（2026-11-28 取证：utt2「百分之十」→「W10%.」）。
    # 不改 `_base_config` 本身：M2-a/M2-b 播 en_0，依赖 peer=en。
    cfg["lang"] = {"mine": "en", "peer": "zh"}
    drv = AppDriver(d, config=cfg, translate_map=_map_file(run_dir))
    with drv:
        proc = perf.ProcessSampler(drv.proc.pid).start()
        drv.wait_listen_ready()  # 旁听链路就绪才播放（N-1056）
        time.sleep(STARTUP_SETTLE_S)  # 抖动余量，见常量注释
        for entry in SENTENCES:
            _play_file(dev, entry)
            time.sleep(0.8)  # 句间留 VAD 断开，保证逐句成 utt（与真人对讲节奏一致）
        subs = _wait_subs(drv, len(SENTENCES))[: len(SENTENCES)]
        _wait_translations(drv, subs)
        time.sleep(4.0)  # 停止播放后再等 > IDLE_AFTER_MS(3s)：tap 没输出流时不来帧，应报 idle 而不是故障
        latencies = drv.log_latencies()
    samples = proc.stop()
    perf.record(case, thresholds, perf.snapshot(drv.log.events, acks=drv.acks,
                                                proc_samples=samples, app_log_latencies=latencies))
    case.evidence["events"] = "m1a/events.ndjson"

    errors, stub_exact = [], []
    for entry in SENTENCES:
        sub, err = _best_match(subs, entry["text"])
        errors.append(round(err, 4))
        got = _translation_of(drv.log, sub)
        stub_exact.append(got == STUB.get(entry["file"], STUB_DEFAULT))
    case.values["sentence_errors"] = errors
    case.values["stub_translation_exact"] = stub_exact
    case.values["subtitle_count"] = len(subs)
    for err in errors:
        case.add(thresholds.judge("m1.subtitle_char_error", err))
    lat = latencies.get("latency_final_shown", [])
    case.values["latency_final_shown_ms"] = lat
    if lat:
        case.add(thresholds.judge("m1.subtitle_latency_ms", max(lat)))
    # H4 的映射键是“源文精确匹配”，而真实 ASR 结果与夹具原文仍可能有出入（同音字、丢尾词），
    # 因此不能用“译文等于某句夹具对应的固定译文”来判定。改为断言：每条字幕的原文都走了桩翻译，
    # 且字幕最终显示的译文就是桩翻译对该原文返回的文本（证明逐句翻译链路真的接通，而不是只翻一句或走真后端）。
    stub_events = [payload(e) for e in drv.log.events if e["event"] == "e2e_stub_translate"]
    by_src = {s.get("src"): s.get("dst") for s in stub_events}
    case.values["stub_matched"] = [s.get("matched") for s in stub_events]
    # 结构断言：每句都真出了字幕，且译文来自桩映射（ASR 轻微差异时命中 `default` 兜底，仍算“有译文”）。
    assert len(subs) >= len(SENTENCES), f"字幕条数不足：{len(subs)} < {len(SENTENCES)}"
    assert all(_translation_of(drv.log, s) for s in subs), "有字幕缺译文"
    assert stub_events, "桩翻译一次都没被调用：H4 没生效（检查 PTT_E2E_TRANSLATE_MAP）"
    assert all(s.get("dst") and s.get("fail") is None for s in stub_events), f"桩翻译出错：{stub_events}"
    untranslated = [payload(s).get("raw") for s in subs if payload(s).get("raw") not in by_src]
    assert untranslated == [], f"这些字幕的原文没经桩翻译：{untranslated}"
    mismatched = [(payload(s).get("raw"), _translation_of(drv.log, s)) for s in subs
                  if _translation_of(drv.log, s) != by_src.get(payload(s).get("raw"))]
    assert mismatched == [], f"字幕译文与桩翻译返回不一致：{mismatched}"
    assert not drv.log.find("e2e_error"), "app 报 e2e_error（看事件文件）"
    # “没声音 = 等待，不是故障”：播放期间与停止播放后都不得出现采集类故障。
    # 停止播放后 `idle`（tap 完全不来帧）与 `ok`（tap 继续送帧/全 0 帧）都算正常，
    # 因此这里断言“只出现正常态”，`idle` 分支本身由 listen/health 单测覆盖。
    health = [payload(e).get("kind") for e in drv.log.events if e["event"] == "listen_health"]
    case.values["listen_health_kinds"] = health
    faults = [k for k in health if k in ("capture_failed", "perm_lost", "silent_frames", "too_quiet", "asr_down")]
    assert faults == [], f"正常播放/静音期间报了故障：{faults}（无输出流曾被误报为 no_stream，见 2026-11-07 修订）"
    case.notes.append("本机停止播放后未观察到 idle（健康保持 ok）——两种都算正常，idle 分支由 listen/health 单测覆盖。")
    case.notes.append("对方语音由宿主进程播放到上面记录的非 BlackHole 输出设备；tap 采集不到时先确认它仍是"
                      "系统默认输出（tap 绑定默认输出），再看缺少“屏幕与系统音频录制”授权的提示。")


@pytest.mark.l3
@pytest.mark.scenario("M1-b")
def test_m1b_peer_speaks_my_language_no_translation(case, thresholds, l3_env, run_dir):
    """M1-b 夹带我的语言（中文）的句子：逐句判语种 → 不调翻译，原文直接当译文"""
    dev = _peer_output(case)
    d = run_dir / "m1b"
    d.mkdir(parents=True, exist_ok=True)
    cfg = _base_config()
    cfg["lang"]["per_sentence"] = True
    drv = AppDriver(d, config=cfg, translate_map=_map_file(run_dir))
    en, zh = EXPECTED[6], EXPECTED[0]  # en_0 句 + zh_0 句
    with drv:
        proc = perf.ProcessSampler(drv.proc.pid).start()
        drv.wait_listen_ready()  # 旁听链路就绪才播放（N-1056）
        time.sleep(STARTUP_SETTLE_S)  # 抖动余量，见常量注释
        _play_file(dev, en)
        time.sleep(0.8)
        _play_file(dev, zh)
        subs = _wait_subs(drv, 2)
        _wait_translations(drv, subs)
        latencies = drv.log_latencies()
        translate_calls = drv.log_stage_events("latency_translate")
    samples = proc.stop()
    perf.record(case, thresholds, perf.snapshot(drv.log.events, acks=drv.acks,
                                                proc_samples=samples, app_log_latencies=latencies))
    case.evidence["events"] = "m1b/events.ndjson"
    en_sub, en_err = _best_match(subs, en["text"])
    zh_sub, zh_err = _best_match(subs, zh["text"])
    case.values["en_error"] = round(en_err, 4)
    case.values["zh_error"] = round(zh_err, 4)
    # N-1137：英文句必须**命中桩映射**（exact 或 fuzzy），不能静默退化为 `default` 英文兜底句；
    # 否则“英文原文 → 中文译文”这条路径实际没被验证。
    en_hit = _stub_hit(drv.log, payload(en_sub).get("raw"))
    case.values["en_stub_match"] = en_hit.get("matched") if en_hit else None
    case.values["en_translated"] = _translation_of(drv.log, en_sub)
    assert en_hit is not None, "英文句没经桩翻译（H4 未生效）"
    assert en_hit.get("matched") in ("exact", "fuzzy"), \
        f"英文句桩映射未命中（matched={en_hit.get('matched')}，退化为 default 英文句）"
    assert case.values["en_translated"] == STUB["en_0_A.wav"], \
        f"英文句译文不是夹具中文译文：{case.values['en_translated']!r}"
    zh_translated = _translation_of(drv.log, zh_sub)
    case.values["zh_translated_equals_raw"] = zh_translated == payload(zh_sub).get("raw")
    utt = payload(zh_sub).get("utt_id")
    case.values["translate_calls_for_zh_utt"] = [f for f in translate_calls if f.get("utt") == utt]
    assert zh_translated == payload(zh_sub).get("raw"), "我的语言的句子不应被翻译（译文应等于原文）"
    assert not [f for f in translate_calls if f.get("utt") == utt], "我的语言的句子仍调了翻译"
    assert _translation_of(drv.log, en_sub), "对方语言的句子缺译文"


def _has_tts_assets() -> bool:
    """M2 朗读中文译文，需要默认中文槽的 melo 与（英文槽）vctk（均为推荐包成员，分类读 spec/models-manifest.json 的 profiles）。"""
    return models.is_installed(models.by_id("tts_melo")) and models.is_installed(models.by_id("tts_vctk"))


# 朗读输出：产品规则禁止把朗读送到虚拟麦/非耳机输出（会被暂停），所以普通构建没法把朗读录回来。
# e2e 测试 app 带钩子 H7（`PTT_E2E_TTS_OUT`）：显式指定一个回环输出，绕过安全闸；用例从它的输入端录回。
# 只能用 BlackHole 2ch：平台写入端要求 2 声道（BlackHole 16ch 是 16 声道，打不开），
# 而本机唯一的 2 声道回环就是它（同时是默认虚拟麦——正常构建禁止写虚拟麦，H7 仅在测试构建存在）。
TTS_OUT_NAME = "BlackHole 2ch"


def _m2_config(**listen) -> dict:
    cfg = _base_config(output="both", **listen)
    cfg["speak"]["passthrough"] = "off"  # 旁听朗读用例不动麦克风/虚拟麦，避免直通写入与录回互相干扰
    cfg["devices"] = {"tts_out": TTS_OUT_NAME}
    return cfg


def _tts_out_env() -> dict[str, str]:
    if find_device(TTS_OUT_NAME, kind="input") is None:
        pytest.skip(f"缺少 {TTS_OUT_NAME}：M2 需要能录回朗读音的回环设备（见 bash scripts/e2e-doctor.sh）")
    return {"PTT_E2E_TTS_OUT": TTS_OUT_NAME}


# 朗读尾部静音判定：melo 分块合成在机器忙/长句时块间停顿可超过 400 ms，过早返回会把录回截成
# 开头几个词（2026-12-06 M2-a 实测：录回仅 600 ms 有声，转写为空、CER=1.0）。取 1.2 s 覆盖
# 正常的合成块间停顿，又不会把下一句的朗读算进来（M2 用例只播一句）。
TTS_TAIL_QUIET_MS = 1200


def _record_until_subtitle(drv: AppDriver, rec: Recorder, n: int, timeout: float = 90.0) -> None:
    """等到第 n 条旁听字幕出现，再等到这次朗读**播完**（有声→连续静音 ≥1.2 s）才返回。

    不能固定 sleep 3 秒：朗读排在字幕之后，且合成耗时随引擎/机器变化（2026-11-07 Kokoro 接入后
    约 0.7–1 s/秒音频，固定 3 秒会把句子截断，录回只剩开头几个词）。按录回电平判断真实起止。
    """
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if len(_listen_subs(drv.log)) >= n:
            break
        time.sleep(0.1)
    else:
        _wait_subs(drv, n, timeout=0.1)  # 统一抛出“没等到字幕”的明确错误
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        a = metrics.analyze(rec.peek(), rec.rate)
        if (a.last_active_ms is not None and a.duration_ms - a.last_active_ms >= TTS_TAIL_QUIET_MS):
            return
        time.sleep(0.1)
    raise TimeoutError(f"{timeout}s 内没等到朗读播完（{TTS_OUT_NAME} 录回没有“有声→静音”）")


@pytest.mark.l3
@pytest.mark.scenario("M2-a")
def test_m2a_listen_with_voice_is_audible_and_continuous(case, thresholds, l3_env, run_dir):
    """M2-a 旁听 + 朗读：字幕同 M1，且朗读的译文经虚拟输出录回转写≈桩译文、无 tts_underrun"""
    transcribe.require_available()  # 录回转写依赖推荐包模型 asr_stream：缺失时 SKIP（不是 ERROR）
    if not _has_tts_assets():
        pytest.skip(f"缺默认 TTS 模型 {paths.MODELS / MELO_DIR} 或 {paths.MODELS / VCTK_DIR}"
                    "（bash scripts/fetch-models.sh）；本用例未验证")
    dev = _peer_output(case)
    env = _tts_out_env()
    bh = find_device(TTS_OUT_NAME, kind="input")
    if bh is None:  # _tts_out_env 已跳过；这里只为类型收窄
        pytest.skip(f"没有 {TTS_OUT_NAME}")
    d = run_dir / "m2a"
    d.mkdir(parents=True, exist_ok=True)
    entry = EXPECTED[6]  # en_0：英文原文 → 中文桩译文（朗读中文）
    drv = AppDriver(d, config=_m2_config(), translate_map=_map_file(run_dir), env=env)
    with drv, Recorder(bh, channels=2) as rec:
        proc = perf.ProcessSampler(drv.proc.pid).start()
        drv.wait_listen_ready()  # 旁听链路就绪才播放（N-1056）
        time.sleep(STARTUP_SETTLE_S)  # 抖动余量，见常量注释
        _play_file(dev, entry)
        _record_until_subtitle(drv, rec, 1)
        recording = rec.stop()
        subs = _listen_subs(drv.log)
        _wait_translations(drv, subs)
        latencies = drv.log_latencies()
        under = drv.log_stage_events("tts_underrun")
        pause_logs = drv.app_log_lines("device_unavailable")
        paused_skips = [payload(e) for e in drv.log.events
                        if e["event"] == "tts_skipped" and payload(e).get("reason") == "paused"]
    samples = proc.stop()
    perf.record(case, thresholds, perf.snapshot(drv.log.events, acks=drv.acks,
                                                proc_samples=samples, app_log_latencies=latencies))
    recording.save(d / "recorded.wav")
    check_xruns(case, recording)  # E-14：录回丢帧时结论不可信
    case.evidence.update({"recorded": "m2a/recorded.wav", "events": "m2a/events.ndjson"})
    assert subs, "没有旁听字幕（朗读也就无从谈起）"
    sub, err = _best_match(subs, entry["text"])
    case.values["subtitle_error"] = round(err, 4)
    case.values["translated"] = _translation_of(drv.log, sub)
    # N-1137：必须命中桩映射的中文译文（exact/fuzzy），否则朗读的是 `STUB_DEFAULT` 英文兜底句，
    # “朗读中文译文”这条路根本没被验证。实测 en_0 的 ASR 偏差 CER≈0.204，靠模糊命中覆盖。
    hit = _stub_hit(drv.log, payload(sub).get("raw"))
    case.values["stub_match"] = hit.get("matched") if hit else None
    assert hit is not None, "M2-a 的字幕原文没经桩翻译（H4 未生效）"
    assert hit.get("matched") in ("exact", "fuzzy"), \
        f"桩映射未命中（matched={hit.get('matched')}），朗读的是 default 英文兜底句"
    assert case.values["translated"] == STUB[entry["file"]], \
        f"译文不是夹具中文译文：{case.values['translated']!r}"
    a = metrics.analyze(recording.samples, recording.rate)
    case.values["recorded_first_active_ms"] = a.first_active_ms
    assert a.first_active_ms is not None, (
        f"{TTS_OUT_NAME} 录回没有有声：旁听朗读没送到 H7 指定的输出（检查 TTS 模型/声音包与设备名）"
    )
    engines = drv.engines()
    assert engines.get("zh") == "melo", (
        f"朗读中文译文应走 melo（默认中文槽），实际解析为 {engines.get('zh')!r}（全部：{engines}）"
    )
    heard = transcribe.transcribe(recording.samples, recording.rate)
    # 比对基准是**这条字幕实际显示的译文**（朗读的就是它）：H4 的键是源文精确匹配，
    # ASR 与夹具原文有出入时会命中 `default`，用夹具对应的固定译文比会误判。
    spoken = str(case.values["translated"] or "")
    case.values["recorded_text"] = heard
    case.add(thresholds.judge("m2.recorded_char_error", metrics.text_error(spoken, heard)))
    lat = latencies.get("latency_final_shown", [])
    case.values["latency_final_shown_ms"] = lat
    if lat:
        case.add(thresholds.judge("m1.subtitle_latency_ms", max(lat)))
    case.values["tts_underrun_log_lines"] = len(under)
    assert under == [], f"tts_underrun={len(under)}（可听断音；见 app.log 的 ahead_ms/waited_ms）"
    # is_output 回归守卫（000daae0）：双工输出设备（BlackHole 2ch）必须按输出流解析成功，
    # 不得触发 device_unavailable 暂停。app 日志当前不逐条记暂停原因，故同时看事件流里
    # 暂停闸关闭的唯一可观测行为 `tts_skipped{paused}`。
    case.values["device_unavailable_log_lines"] = len(pause_logs)
    case.values["paused_tts_skips"] = len(paused_skips)
    assert pause_logs == [], f"双工输出设备被误判不可用（is_output 回归守卫）：{pause_logs[:2]}"
    assert paused_skips == [], f"朗读被暂停闸住（is_output 回归守卫）：{paused_skips[:2]}"
    case.notes.append("录回含朗读音，转写用同一 ASR；阈值 CER≤0.25（初始候选，待 20 次基线标定）。")


@pytest.mark.l3
@pytest.mark.scenario("M2-b")
def test_m2b_rapid_sentences_do_not_backlog(case, thresholds, l3_env, run_dir):
    """M2-b 对方连续快速说话：字幕逐句出，朗读轴（lag_tts）与字幕轴（lag_sub）各自不超阈值、无断音"""
    if not _has_tts_assets():
        pytest.skip(f"缺默认 TTS 模型 {paths.MODELS / MELO_DIR} 或 {paths.MODELS / VCTK_DIR}"
                    "（bash scripts/fetch-models.sh）；本用例未验证")
    dev = _peer_output(case)
    env = _tts_out_env()
    d = run_dir / "m2b"
    d.mkdir(parents=True, exist_ok=True)
    entries = [EXPECTED[6], EXPECTED[7], EXPECTED[8]]  # en_0/en_1/en_2，三句连说
    # 句间停顿必须超过**有效句尾**，否则按契约就是一个 utt，不是“逐句字幕”。
    # N-1111（spec/audio-pipeline/01 §2）：`listen.vad.min_silence_s` 0.4s + `end_grace_ms` 0.4s
    # = 有效句尾 0.8s，0.4–0.8s 的句中停顿按设计**不切**。夹具播放间隔 0.9s + 夹具自带的首尾静音
    # （en_0/en_1 尾 ~0.1s、下一句头 ~0.05s）≈1.05s，稳定越过 0.8s；仍保持“抢话节奏”（句子之间几乎不留气口）。
    GAP_S = 0.9
    drv = AppDriver(d, config=_m2_config(), translate_map=_map_file(run_dir), env=env)
    with drv:
        proc = perf.ProcessSampler(drv.proc.pid).start()
        drv.wait_listen_ready()  # 旁听链路就绪才播放（N-1056）
        time.sleep(STARTUP_SETTLE_S)  # 抖动余量，见常量注释
        for e in entries:
            _play_file(dev, e)
            time.sleep(GAP_S)
        subs = _wait_subs(drv, len(entries), timeout=120)
        latencies = drv.log_latencies()
        under = drv.log_stage_events("tts_underrun")
        pause_logs = drv.app_log_lines("device_unavailable")
        paused_skips = [payload(e) for e in drv.log.events
                        if e["event"] == "tts_skipped" and payload(e).get("reason") == "paused"]
    samples = proc.stop()
    perf.record(case, thresholds, perf.snapshot(drv.log.events, acks=drv.acks,
                                                proc_samples=samples, app_log_latencies=latencies))
    case.evidence["events"] = "m2b/events.ndjson"
    backlog = [e for e in drv.log.events if e["event"] == "backlog_level"]
    case.values["subtitle_count"] = len(subs)
    case.values["backlog_events"] = [payload(e) for e in backlog]
    case.values["tts_underrun_log_lines"] = len(under)

    # N-1157（T3）：两条轴分开判——`lag_tts` 是朗读轴（用户耳朵听到的译文落后多少），
    # `lag_sub` 是字幕轴（用户眼睛看到的字幕落后多少）。旧断言把任何非 L0 档位都叫“朗读队列堆积”，
    # CPU 争用下字幕轴到 8.34s（同时 q_s=0 / lag_tts=0）也被误报成朗读问题。
    from ptt_e2e.events import backlog_axes

    axes = backlog_axes(drv.log.events)
    lag_tts, lag_sub = axes["lag_tts_s"], axes["lag_sub_s"]
    case.values["max_lag_tts_s"] = round(lag_tts, 3)
    case.values["max_lag_sub_s"] = round(lag_sub, 3)
    case.values["max_q_s"] = int(axes["q_s"])
    case.values["max_q_t"] = int(axes["q_t"])
    assert len(subs) >= len(entries), f"快速连说时字幕丢句：{len(subs)} < {len(entries)}"
    # E-09：先证明事件通道活着（否则下面的阈值在没有事件时真空成立）。
    assert drv.log.count("e2e_ready") >= 1, "事件通道没有任何 e2e_ready，否定断言无意义"
    for name, value, axis in (("m2b.lag_tts_s", lag_tts, "朗读轴"),
                              ("m2b.lag_sub_s", lag_sub, "字幕轴")):
        verdict = thresholds.judge(name, round(value, 3))
        case.add(verdict)
        assert verdict.status != "FAIL", (
            f"{axis}滞后 {value:.2f}s 超过阈值 {verdict.threshold:g}s（{name}）；"
            f"本轮 q_s={case.values['max_q_s']} q_t={case.values['max_q_t']}")
    assert under == [], f"tts_underrun={len(under)}（可听断音）"
    # is_output 回归守卫（000daae0）：连续快说时也不得出现 device_unavailable 暂停。
    case.values["device_unavailable_log_lines"] = len(pause_logs)
    case.values["paused_tts_skips"] = len(paused_skips)
    assert pause_logs == [], f"双工输出设备被误判不可用（is_output 回归守卫）：{pause_logs[:2]}"
    assert paused_skips == [], f"朗读被暂停闸住（is_output 回归守卫）：{paused_skips[:2]}"
    engines = drv.engines()
    assert engines.get("zh") == "melo", (
        f"朗读中文译文应走 melo（默认中文槽），实际解析为 {engines.get('zh')!r}（全部：{engines}）"
    )
