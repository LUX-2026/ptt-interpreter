"""音频与文本度量库（纯 Python + numpy，无设备、无授权，L1 单测覆盖）。

口径与 Rust `apps/desktop/src-tauri/src/loopback_analysis.rs` 一致（100 ms RMS 窗、有声下限 −50 dBFS、缺口 > 150 ms），
两边对拍见 `tests/e2e/fixtures/parity.json` 与 `apps/desktop/src-tauri/tests/e2e_metrics_parity.rs`。

差分法：同一句译文由 TTS 离线直接合成成“基线 wav”，录回与基线比较，
自然停顿因此被抵消；判定量是“录回 − 基线”的增量，而不是绝对值。
"""

from __future__ import annotations

import re
import unicodedata
from dataclasses import dataclass, field

import numpy as np
from rapidfuzz.distance import Levenshtein

WINDOW_MS = 100
ACTIVE_FLOOR_DBFS = -50.0
MAX_GAP_MS = 150
SILENT_DBFS = -120.0


def _db(x: float) -> float:
    return SILENT_DBFS if x <= 1e-6 else 20.0 * float(np.log10(x))


@dataclass
class Analysis:
    rate: int
    duration_ms: int
    windows_dbfs: list[float]
    peak_dbfs: float
    rms_dbfs: float
    first_active_ms: int | None
    last_active_ms: int | None
    active_ratio: float


def to_mono(x: np.ndarray) -> np.ndarray:
    x = np.asarray(x, dtype=np.float32)
    return x if x.ndim == 1 else x.mean(axis=1).astype(np.float32)


def analyze(samples: np.ndarray, rate: int, window_ms: int = WINDOW_MS) -> Analysis:
    """逐窗口 RMS（与 Rust `analyze` 同口径，window_ms 默认 100）。"""
    x = to_mono(samples).astype(np.float64)
    win = max(1, rate * window_ms // 1000)
    windows: list[float] = []
    for i in range(0, len(x), win):
        c = x[i : i + win]
        windows.append(_db(float(np.sqrt(np.mean(c * c)))))
    active = [i for i, w in enumerate(windows) if w > ACTIVE_FLOOR_DBFS]
    peak = float(np.max(np.abs(x))) if len(x) else 0.0
    rms = float(np.sqrt(np.mean(x * x))) if len(x) else 0.0
    return Analysis(
        rate=rate,
        duration_ms=len(x) * 1000 // max(rate, 1),
        windows_dbfs=windows,
        peak_dbfs=_db(peak),
        rms_dbfs=_db(rms),
        first_active_ms=active[0] * window_ms if active else None,
        last_active_ms=(active[-1] + 1) * window_ms if active else None,
        active_ratio=len(active) / len(windows) if windows else 0.0,
    )


def gaps(a: Analysis, spans: list[tuple[int, int]] | None = None, *, window_ms: int = WINDOW_MS,
         min_gap_ms: int = MAX_GAP_MS) -> list[tuple[int, int]]:
    """期望区间内的缺口（连续静音窗口段，毫秒区间），只返回长度 > min_gap_ms 的。
    `spans=None` 表示取“首个有声到最后有声”（句内缺口，不含首尾静音）。"""
    if spans is None:
        if a.first_active_ms is None or a.last_active_ms is None:
            return []
        spans = [(a.first_active_ms, a.last_active_ms)]
    out: list[tuple[int, int]] = []
    for s_ms, e_ms in spans:
        lo, hi = s_ms // window_ms, -(-e_ms // window_ms)
        run: int | None = None
        for i in range(lo, hi):
            quiet = i >= len(a.windows_dbfs) or a.windows_dbfs[i] <= ACTIVE_FLOOR_DBFS
            if quiet and run is None:
                run = i
            elif not quiet and run is not None:
                _push(out, run, i, window_ms, min_gap_ms)
                run = None
        if run is not None:
            _push(out, run, hi, window_ms, min_gap_ms)
    return out


def _push(out: list[tuple[int, int]], lo: int, hi: int, window_ms: int, min_gap_ms: int) -> None:
    s, e = lo * window_ms, hi * window_ms
    if e - s > min_gap_ms:
        out.append((s, e))


def silence_ratio(a: Analysis) -> float:
    """首个有声到最后有声之间的静音窗口占比 0..1（句内静音占比；无有声返回 1）。"""
    if a.first_active_ms is None or a.last_active_ms is None:
        return 1.0
    lo, hi = a.first_active_ms // WINDOW_MS, a.last_active_ms // WINDOW_MS
    seg = a.windows_dbfs[lo:hi]
    return sum(1 for w in seg if w <= ACTIVE_FLOOR_DBFS) / len(seg) if seg else 1.0


def voiced_span_ms(samples: np.ndarray, rate: int) -> int:
    """首个有声窗口到最后一个有声窗口的毫秒跨度（与 `analyze` 同口径；无有声返回 0）。

    与文本无关的“有没有把整句播出来”度量（E-04）：截断/只播开头/静音都会让跨度显著变小，
    而 CER 在“尾部整段没播”之外不一定能反映短一半的播放。
    """
    a = analyze(samples, rate)
    if a.first_active_ms is None or a.last_active_ms is None:
        return 0
    return a.last_active_ms - a.first_active_ms


def has_audible_content(samples: np.ndarray, rate: int) -> bool:
    """录回是否真有可听内容：峰值与 RMS 都高于现有有声下限 `ACTIVE_FLOOR_DBFS`。

    只用 `analyze` 已有的两个电平量，不新造阈值；判“有没有声音”，不判内容（内容是 CER 与时长的活）。
    """
    a = analyze(samples, rate)
    return a.peak_dbfs > ACTIVE_FLOOR_DBFS and a.rms_dbfs > ACTIVE_FLOOR_DBFS


def periodic_dips(samples: np.ndarray, rate: int, *, lo_ms: int = 60, hi_ms: int = 140,
                  dip_db_below_median: float = 25.0) -> int:
    """句内“周期性凹陷”次数：20 ms 窗 RMS 比句内有声中位数低 `dip_db_below_median` dB 以上、
    且连续时长在 [lo_ms, hi_ms] 的凹陷个数（对应欠载/块间隙造成的 80–120 ms 抖动）。差分判定用。"""
    x = to_mono(samples).astype(np.float64)
    win = max(1, rate * 20 // 1000)
    levels = [_db(float(np.sqrt(np.mean(x[i : i + win] ** 2)))) for i in range(0, len(x) - win + 1, win)]
    act = [i for i, v in enumerate(levels) if v > ACTIVE_FLOOR_DBFS]
    if len(act) < 5:
        return 0
    seg = levels[act[0] : act[-1] + 1]
    med = float(np.median([v for v in seg if v > ACTIVE_FLOOR_DBFS]))
    thr = med - dip_db_below_median
    count, run = 0, 0
    for v in seg + [med]:  # 末尾补一个正常窗，结算最后一段
        if v < thr:
            run += 1
        else:
            if run and lo_ms <= run * 20 <= hi_ms:
                count += 1
            run = 0
    return count


def correlation_with_lag(a: np.ndarray, b: np.ndarray, *, rate: int,
                         max_lag_s: float = 1.0) -> tuple[float, int]:
    """两段信号在 ±`max_lag_s` 带内的最大归一化互相关，返回 `(分数, 滞后毫秒)`。

    滞后为正表示 `a` 比 `b` 晚（`a` 里多出的前缀 = 对齐偏移）。只在带内取峰：超出 ±1 s 的重复播放/
    缓冲区残留不算“同一段声音”，否则整段相关会虚高。
    """
    a, b = to_mono(a).astype(np.float64), to_mono(b).astype(np.float64)
    if len(a) == 0 or len(b) == 0:
        return 0.0, 0
    n = 1 << int(np.ceil(np.log2(len(a) + len(b))))
    fa, fb = np.fft.rfft(a, n), np.fft.rfft(b, n)
    cc = np.abs(np.fft.irfft(fa * np.conj(fb), n))
    denom = float(np.linalg.norm(a) * np.linalg.norm(b)) or 1.0
    max_lag = max(1, int(round(rate * max_lag_s)))
    lags = np.concatenate([np.arange(0, max_lag + 1), np.arange(n - max_lag, n)])
    lags = lags[lags < n]
    k = int(lags[int(np.argmax(cc[lags]))])
    lag_samples = k if k <= n // 2 else k - n
    return float(cc[k] / denom), int(round(lag_samples * 1000 / rate))


def correlation(a: np.ndarray, b: np.ndarray, *, rate: int, max_lag_s: float = 1.0) -> float:
    """±`max_lag_s`（默认 1 s）带内的最大归一化互相关。直通用例判“录回 ≈ 送入的原声”。"""
    return correlation_with_lag(a, b, rate=rate, max_lag_s=max_lag_s)[0]


# ───────────── 文本相似度 ─────────────

_CJK = re.compile(r"[㐀-鿿]")


def normalize_text(s: str) -> str:
    """比对前归一：NFKC（全半角统一）、小写、去标点与空白。"""
    s = unicodedata.normalize("NFKC", s).lower()
    return "".join(c for c in s if not (unicodedata.category(c)[0] in "PSZ" or c.isspace()))


def cer(ref: str, hyp: str) -> float:
    """字符级错误率（中文用）：编辑距离 / 参考长度。"""
    r, h = normalize_text(ref), normalize_text(hyp)
    return Levenshtein.distance(r, h) / max(len(r), 1)


def wer(ref: str, hyp: str) -> float:
    """词级错误率（英文用）：按词编辑距离 / 参考词数。"""
    def words(s: str) -> list[str]:
        s = unicodedata.normalize("NFKC", s).lower()
        s = "".join(c if not (unicodedata.category(c)[0] in "PS") else " " for c in s)
        return s.split()
    r, h = words(ref), words(hyp)
    return Levenshtein.distance(r, h) / max(len(r), 1)


def text_error(ref: str, hyp: str) -> float:
    """按参考文本语种自动选 CER（含汉字）或 WER。"""
    return cer(ref, hyp) if _CJK.search(ref) else wer(ref, hyp)


# ───────────── 延迟 ─────────────

def latency_ms(events: list[dict], start: str, end: str, *, start_nth: int = 0, end_after_start: bool = True) -> float | None:
    """事件流里 `start` 事件到**其后第一个** `end` 事件的毫秒差（t_ms 为 app 内单调时钟）。缺事件返回 None。

    E-22：只在起点**之后**的列表位置找结束事件（乱序事件里，起点前出现、t_ms 却更大的结束事件不能被算进来）；
    差值必须 > 0，否则说明时钟/顺序异常，返回 None 而不是负数或 0。
    """
    starts = [i for i, e in enumerate(events) if e["event"] == start]
    if len(starts) <= start_nth:
        return None
    i0 = starts[start_nth]
    t0 = events[i0]["t_ms"]
    for e in events[i0 + 1:]:
        if e["event"] == end and (not end_after_start or e["t_ms"] >= t0):
            dt = float(e["t_ms"] - t0)
            return dt if dt > 0 else None
    return None


@dataclass
class DiffResult:
    """差分比较结果（录回 vs 基线）。数值都是“录回 − 基线”或各自绝对值，供阈值判定与报告。"""
    gaps_rec: int
    gaps_base: int
    longest_gap_rec_ms: int
    longest_gap_base_ms: int
    silence_ratio_rec: float
    silence_ratio_base: float
    dips_rec: int
    dips_base: int
    duration_rec_ms: int
    duration_base_ms: int
    gap_windows_rec: list[tuple[int, int]] = field(default_factory=list)

    @property
    def extra_gaps(self) -> int:
        return self.gaps_rec - self.gaps_base

    @property
    def extra_longest_gap_ms(self) -> int:
        return self.longest_gap_rec_ms - self.longest_gap_base_ms

    @property
    def extra_silence_pp(self) -> float:
        return (self.silence_ratio_rec - self.silence_ratio_base) * 100.0

    @property
    def extra_dips(self) -> int:
        return self.dips_rec - self.dips_base

    def values(self) -> dict[str, float]:
        return {
            "extra_gaps": self.extra_gaps,
            "extra_longest_gap_ms": self.extra_longest_gap_ms,
            "extra_silence_pp": round(self.extra_silence_pp, 2),
            "extra_dips": self.extra_dips,
            "duration_rec_ms": self.duration_rec_ms,
            "duration_base_ms": self.duration_base_ms,
        }


def diff_continuity(rec: np.ndarray, rec_rate: int, base: np.ndarray, base_rate: int) -> DiffResult:
    ar, ab = analyze(rec, rec_rate), analyze(base, base_rate)
    gr, gb = gaps(ar), gaps(ab)

    def longest(g: list[tuple[int, int]]) -> int:
        return max((e - s for s, e in g), default=0)

    return DiffResult(
        gaps_rec=len(gr), gaps_base=len(gb),
        longest_gap_rec_ms=longest(gr), longest_gap_base_ms=longest(gb),
        silence_ratio_rec=silence_ratio(ar), silence_ratio_base=silence_ratio(ab),
        dips_rec=periodic_dips(rec, rec_rate), dips_base=periodic_dips(base, base_rate),
        duration_rec_ms=(ar.last_active_ms or 0) - (ar.first_active_ms or 0),
        duration_base_ms=(ab.last_active_ms or 0) - (ab.first_active_ms or 0),
        gap_windows_rec=gr,
    )
