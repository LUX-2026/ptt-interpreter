"""L1：度量库单测（纯 Python，无设备、无授权）。"""

from __future__ import annotations

import numpy as np
import pytest

from ptt_e2e import metrics as m
from ptt_e2e.config import M4B_MAX_RECORDED_SILENCE_RATIO, M4B_MIN_VOICED_RATIO

RATE = 16_000


def tone(ms: int, amp: float = 0.3, hz: float = 440.0, rate: int = RATE) -> np.ndarray:
    n = rate * ms // 1000
    return (amp * np.sin(2 * np.pi * hz * np.arange(n) / rate)).astype(np.float32)


def silence(ms: int, rate: int = RATE) -> np.ndarray:
    return np.zeros(rate * ms // 1000, np.float32)


def cat(*parts: np.ndarray) -> np.ndarray:
    return np.concatenate(parts)


def test_analyze_levels_and_active_span():
    x = cat(silence(300), tone(1000), silence(200))
    a = m.analyze(x, RATE)
    assert a.duration_ms == 1500
    assert a.first_active_ms == 300 and a.last_active_ms == 1300
    assert a.windows_dbfs[0] == m.SILENT_DBFS
    assert a.peak_dbfs == pytest.approx(20 * np.log10(0.3), abs=0.1)
    assert 0.6 < a.active_ratio < 0.7


def test_gaps_ignores_short_boundary_jitter_but_finds_real_gap():
    ok = cat(tone(1000), silence(100), tone(1000))  # 一个窗口的抖动不算缺口
    assert m.gaps(m.analyze(ok, RATE)) == []
    bad = cat(tone(1000), silence(400), tone(1000))
    g = m.gaps(m.analyze(bad, RATE))
    assert len(g) == 1 and 300 <= g[0][1] - g[0][0] <= 500


def test_gaps_with_explicit_spans_counts_leading_silence():
    x = cat(silence(500), tone(500))
    a = m.analyze(x, RATE)
    assert m.gaps(a) == []  # 默认只看首个有声之后
    assert m.gaps(a, [(0, 1000)]) == [(0, 500)]


def test_silence_ratio_is_inside_voiced_span_only():
    x = cat(silence(1000), tone(900), silence(300), tone(800), silence(1000))
    assert m.silence_ratio(m.analyze(x, RATE)) == pytest.approx(300 / 2000, abs=0.06)
    assert m.silence_ratio(m.analyze(silence(500), RATE)) == 1.0


def test_periodic_dips_counts_only_60_to_140ms_dips():
    base = tone(2000)
    dipped = base.copy()
    for start_ms in (300, 800, 1300):  # 三处 100ms 凹陷
        a, b = RATE * start_ms // 1000, RATE * (start_ms + 100) // 1000
        dipped[a:b] = 0
    long_gap = base.copy()
    long_gap[RATE * 500 // 1000 : RATE * 900 // 1000] = 0  # 400ms 缺口不算“周期性凹陷”
    assert m.periodic_dips(base, RATE) == 0
    assert m.periodic_dips(dipped, RATE) == 3
    assert m.periodic_dips(long_gap, RATE) == 0


def test_diff_continuity_reports_extra_over_baseline():
    base = cat(tone(1000), silence(400), tone(1000))  # 基线自带一个自然停顿
    rec_same = cat(silence(300), base, silence(300))
    d = m.diff_continuity(rec_same, RATE, base, RATE)
    assert d.extra_gaps == 0 and d.extra_longest_gap_ms == 0 and abs(d.extra_silence_pp) < 1.0
    rec_bad = cat(tone(600), silence(300), tone(400), silence(400), tone(400), silence(300), tone(300))
    d2 = m.diff_continuity(rec_bad, RATE, base, RATE)
    assert d2.extra_gaps >= 1


def test_correlation_detects_same_signal_with_offset_and_rejects_other():
    rng = np.random.default_rng(1)
    x = rng.standard_normal(RATE).astype(np.float32)
    shifted = cat(np.zeros(800, np.float32), x * 0.5)
    assert m.correlation(shifted, x, rate=RATE) > 0.95
    other = rng.standard_normal(RATE).astype(np.float32)
    assert m.correlation(other, x, rate=RATE) < 0.2


def test_voiced_span_and_audibility_catch_truncated_or_silent_recording():
    """E-04 对照：M4-b 的“有声时长/可听内容”断言必须能抓到坏的录回（纯样本，不依赖设备与夹具 wav）。

    用例里的比较是 `voiced_span_ms(录回) >= voiced_span_ms(源句) * M4B_MIN_VOICED_RATIO` 与
    `has_audible_content(录回)`（常量从 `ptt_e2e.config` 来，L1 与 L3 同源，R-04）。
    这里用同样的两个函数喂已知好样本与已知坏样本：好必绿、坏必红，证明这两条断言不是装饰。
    """
    src = cat(silence(200), tone(2000), silence(300))  # 夹具源句：2000 ms 有声
    src_ms = m.voiced_span_ms(src, RATE)
    assert src_ms == 2000
    truncated = src[: len(src) // 2]  # 录回只播了前半段（裁到 50%）
    assert m.voiced_span_ms(truncated, RATE) < src_ms * M4B_MIN_VOICED_RATIO
    assert m.voiced_span_ms(silence(1500), RATE) == 0  # 全静音：跨度为 0，同样红
    assert m.has_audible_content(src, RATE)
    assert not m.has_audible_content(silence(1500), RATE)


def test_m4b_shared_constants_catch_tail_cut_and_mid_sentence_silence():
    """R-02 / R-04：两条 M4-b 断言互补，覆盖 `voiced_span_ms` 的两个盲区。

    - 尾部削 50%：有声跨度减半 → `M4B_MIN_VOICED_RATIO` 必红；
    - 中间挖 400 ms：首尾跨度几乎不变（旧断言看不出来）→ `M4B_MAX_RECORDED_SILENCE_RATIO` 必红。
    好样本是“2400 ms 有声 + 100 ms 句内自然停顿”（≈4.2%，与 20 轮基线 3.5–4.5% 同量级），两条都绿。
    """
    good = cat(silence(200), tone(700), silence(100), tone(1600), silence(300))
    src_ms = m.voiced_span_ms(good, RATE)
    assert src_ms == 2400
    assert m.silence_ratio(m.analyze(good, RATE)) <= M4B_MAX_RECORDED_SILENCE_RATIO
    # 尾部削掉 50%：跨度 1200 ms < 2400 × 0.6，时长比必红。
    tail_cut = good[: len(good) // 2]
    assert m.voiced_span_ms(tail_cut, RATE) < src_ms * M4B_MIN_VOICED_RATIO
    # 中间挖 400 ms 静音：首尾跨度仍是 2400 ms（时长比照旧绿），静音占比升到 ≈0.21 → 必红。
    holed = good.copy()
    start = RATE * 1200 // 1000
    holed[start: start + RATE * 400 // 1000] = 0
    a = m.analyze(holed, RATE)
    assert m.voiced_span_ms(holed, RATE) == src_ms, "中途挖洞不改变首尾跨度，说明时长比确实抓不到"
    assert m.silence_ratio(a) > M4B_MAX_RECORDED_SILENCE_RATIO


def test_text_normalization_and_error_rates():
    assert m.normalize_text("Ｈｅｌｌｏ，  World！") == "helloworld"
    assert m.cer("请在明天会议开始之前把报告发给我", "请在明天会议开始之前把报告发给我。") == 0.0
    assert m.cer("你好世界", "你好") == pytest.approx(0.5)
    assert m.wer("send me the report", "Send me the Report.") == 0.0
    assert m.wer("send me the report", "send the report") == pytest.approx(0.25)
    assert m.text_error("你好", "你好") == 0.0 and m.text_error("a b", "a c") == pytest.approx(0.5)


def test_latency_between_events():
    ev = [{"event": "hold", "t_ms": 100}, {"event": "x", "t_ms": 150}, {"event": "done", "t_ms": 900}]
    assert m.latency_ms(ev, "hold", "done") == 800
    assert m.latency_ms(ev, "hold", "missing") is None
    assert m.latency_ms(ev, "nope", "done") is None


def test_latency_ignores_end_events_out_of_order_before_start(tmp_path=None):
    """E-22：结束事件只在起点**之后**按列表顺序找；起点前出现的乱序事件不得被当成结束。"""
    ev = [{"event": "done", "t_ms": 2000}, {"event": "hold", "t_ms": 1000}, {"event": "done", "t_ms": 1500}]
    assert m.latency_ms(ev, "hold", "done") == 500


def test_correlation_peak_is_limited_to_one_second_lag():
    """E-10：允许 ≤±1s 对齐；超出该带的重复播放/5 秒缓冲不得给出高分。"""
    rng = np.random.default_rng(2)
    x = rng.standard_normal(2 * RATE).astype(np.float32)
    delayed_2s = cat(np.zeros(2 * RATE, np.float32), x)
    assert m.correlation(delayed_2s, x, rate=RATE) < 0.5
    v, _ = m.correlation_with_lag(delayed_2s, x, rate=RATE)
    assert v < 0.5
    half = cat(np.zeros(RATE // 2, np.float32), x)
    v2, lag2 = m.correlation_with_lag(half, x, rate=RATE)
    assert v2 > 0.95 and 400 <= abs(lag2) <= 600
