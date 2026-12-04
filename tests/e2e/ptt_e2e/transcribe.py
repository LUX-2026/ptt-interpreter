"""本地离线转写（与 scripts/py/transcribe_ref.py 同一模型：x-asr 480ms 流式 zipformer，中英都可、自带标点）。

“同模型自证”只能发现丢字/截断/断续等管线破坏，不能发现模型本身的偏差（报告里会注明）。
sherpa_onnx 只在调用时导入（L1 不依赖）。模型目录可用 PTT_ASR_DIR 覆盖。
"""

from __future__ import annotations

import os
from pathlib import Path

import numpy as np

from . import models, paths
from .audio_io import resample

# 录回转写用的就是这个可选模型（`spec/models-manifest.json` 的 asr_stream）；目录名从清单取，不手抄。
XASR_DIR = models.by_id("asr_stream").name
_recognizer = None


def model_dir() -> Path:
    return Path(os.environ.get("PTT_ASR_DIR", paths.MODELS / XASR_DIR))


def require_available() -> None:
    """可选模型缺失时让用例 SKIP（不是 ERROR）：录回音频无法转写，本用例未验证。

    T1：干净安装（发布包按 delivery 不随包 asr_stream）上，转写类用例必须给出明确的缺项 SKIP，
    而不是在 `transcribe()` 里抛 FileNotFoundError 被记成 ERROR。
    """
    if model_dir().exists():
        return
    import pytest

    pytest.skip(f"缺可选模型 asr_stream（{model_dir()}）：录回音频无法转写，本用例未验证；"
                "需要时跑 bash scripts/fetch-models.sh")


def _get():
    global _recognizer
    if _recognizer is None:
        import sherpa_onnx as so
        d = model_dir()
        if not d.exists():
            raise FileNotFoundError(f"缺转写模型 {d}；先跑 bash scripts/fetch-models.sh")
        _recognizer = so.OnlineRecognizer.from_transducer(
            tokens=f"{d}/tokens.txt", encoder=f"{d}/encoder.int8.onnx", decoder=f"{d}/decoder.onnx",
            joiner=f"{d}/joiner.int8.onnx", num_threads=2, sample_rate=16000, feature_dim=80, decoding_method="greedy_search")
    return _recognizer


def transcribe(samples: np.ndarray, rate: int) -> str:
    """单声道 f32 → 文本。尾部补 0.8 s 静音，让流式解码器吐出最后一个词。"""
    r = _get()
    x = resample(samples, rate, 16000)
    x = np.concatenate([x, np.zeros(int(16000 * 0.8), np.float32)])
    s = r.create_stream()
    for i in range(0, len(x), 1600):
        s.accept_waveform(16000, x[i : i + 1600])
        while r.is_ready(s):
            r.decode_stream(s)
    s.input_finished()
    while r.is_ready(s):
        r.decode_stream(s)
    res = r.get_result(s)
    return (res if isinstance(res, str) else res.text).strip()
