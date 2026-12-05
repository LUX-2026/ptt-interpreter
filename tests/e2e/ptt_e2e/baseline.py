"""R2 差分法的“基线 wav”：同一句译文由本地 TTS（首选 Kokoro，经 sherpa-onnx）离线直接合成，不经 app 管线。

`synth_text` 也用来给 R2 造长中文输入（避免为了“长原文”再往 git 放一份长录音）。

**Kokoro 不在最小/推荐计划内（`spec/models-manifest.json` 的 tts_fixed，按需下载）**：它是差分测量的
辅助 artifact，不是产品必需。缺 Kokoro 时：
- `synth_text` 退回用推荐包成员 melo（产品默认中文槽）合成输入，R2 仍能跑；
- `synth_baseline` 返回 None，用例跳过差分判定，改为用 melo/vctk 做可用性断言（见 `l3/test_m3a_speak_translate.py`）。
Kokoro 存在时行为与以前完全一致（开发者本机 14/14 不变）。
基线与录回比较，抵消语音本身的自然停顿；基线缓存在 `.cache/e2e/baselines/<文本哈希>.wav`（不入 git）。
注意：基线用 Kokoro，被测 app 的合成声可能是别的引擎/音色——差分只比“连续性”，不比音色。
"""

from __future__ import annotations

import hashlib
import os
from pathlib import Path

import numpy as np

from . import models, paths
from .audio_io import read_wav, write_wav

# 模型目录名一律从清单取（唯一真源），不在本文件手抄。
KOKORO_DIR = models.by_id("tts_fixed").name
MELO_DIR = models.by_id("tts_melo").name
VCTK_DIR = models.by_id("tts_vctk").name
DEFAULT_SID = 3  # 与 tests/fixtures/synthetic 的说话人 A 一致
VCTK_DEFAULT_SID = 32  # 产品 voice.vctk_sid 默认 p259 → sherpa id 32（crates/tts/src/engine/vctk.rs）


def kokoro_dir() -> Path:
    return Path(os.environ.get("PTT_KOKORO_DIR", paths.MODELS / KOKORO_DIR))


def kokoro_available() -> bool:
    return kokoro_dir().exists()


def melo_dir() -> Path:
    return Path(os.environ.get("PTT_MELO_DIR", paths.MODELS / MELO_DIR))


def vctk_dir() -> Path:
    return Path(os.environ.get("PTT_VCTK_DIR", paths.MODELS / VCTK_DIR))


def cache_path(text: str, sid: int) -> Path:
    h = hashlib.sha256(f"{sid}|{text}".encode()).hexdigest()[:16]
    return paths.RUNS / "baselines" / f"{h}.wav"


def synth_kokoro(text: str, sid: int = DEFAULT_SID) -> tuple[np.ndarray, int]:
    """Kokoro 离线合成一句话（不写缓存）。缺模型直接报错，由调用方先看 `kokoro_available()`。"""
    import sherpa_onnx as so

    k = kokoro_dir()
    if not k.exists():
        raise FileNotFoundError(f"缺按需模型 Kokoro {k}（不在最小/推荐计划内）；先跑 bash scripts/fetch-models.sh --only tts_fixed")
    cfg = so.OfflineTtsConfig(model=so.OfflineTtsModelConfig(kokoro=so.OfflineTtsKokoroModelConfig(
        model=f"{k}/model.int8.onnx", voices=f"{k}/voices.bin", tokens=f"{k}/tokens.txt", data_dir=f"{k}/espeak-ng-data",
        dict_dir=f"{k}/dict", lexicon=f"{k}/lexicon-us-en.txt,{k}/lexicon-zh.txt"), num_threads=4))
    a = so.OfflineTts(cfg).generate(text, sid=sid, speed=1.0)
    return np.array(a.samples, dtype=np.float32), a.sample_rate


def synth_melo(text: str) -> tuple[np.ndarray, int]:
    """推荐包成员 melo（产品默认中文槽，44.1 kHz、单说话人）离线合成；Kokoro 缺失时给 R2 造输入。"""
    import sherpa_onnx as so

    k = melo_dir()
    for name in ("model.onnx", "lexicon.txt", "tokens.txt"):
        if not (k / name).is_file():
            raise FileNotFoundError(f"缺推荐包模型 tts_melo 的 {k / name}；先跑 bash scripts/fetch-models.sh --only tts_melo")
    cfg = so.OfflineTtsConfig(model=so.OfflineTtsModelConfig(vits=so.OfflineTtsVitsModelConfig(
        model=f"{k}/model.onnx", lexicon=f"{k}/lexicon.txt", tokens=f"{k}/tokens.txt"), num_threads=4))
    a = so.OfflineTts(cfg).generate(text, sid=0, speed=1.0)
    return np.array(a.samples, dtype=np.float32), a.sample_rate


def synth_vctk(text: str, sid: int = VCTK_DEFAULT_SID) -> tuple[np.ndarray, int]:
    """推荐包成员 VCTK（产品默认英文槽，22.05 kHz）离线合成；用于“计划成员可用性”断言。"""
    import sherpa_onnx as so

    k = vctk_dir()
    for name in ("vits-vctk.onnx", "lexicon.txt", "tokens.txt"):
        if not (k / name).is_file():
            raise FileNotFoundError(f"缺推荐包模型 tts_vctk 的 {k / name}；先跑 bash scripts/fetch-models.sh --only tts_vctk")
    cfg = so.OfflineTtsConfig(model=so.OfflineTtsModelConfig(vits=so.OfflineTtsVitsModelConfig(
        model=f"{k}/vits-vctk.onnx", lexicon=f"{k}/lexicon.txt", tokens=f"{k}/tokens.txt"), num_threads=4))
    a = so.OfflineTts(cfg).generate(text, sid=sid, speed=1.0)
    return np.array(a.samples, dtype=np.float32), a.sample_rate


def synth_text(text: str, sid: int = DEFAULT_SID) -> tuple[np.ndarray, int]:
    """造 R2 的长中文输入：Kokoro 在就用 Kokoro（与原行为一致），缺失时退回推荐包成员 melo。"""
    if kokoro_available():
        return synth_kokoro(text, sid)
    return synth_melo(text)


def synth_baseline(text: str, sid: int = DEFAULT_SID) -> tuple[np.ndarray, int] | None:
    """差分基线（Kokoro）。Kokoro 缺失时返回 None：基线是测量辅助，不是产品必需，调用方跳过差分判定。"""
    if not kokoro_available():
        return None
    p = cache_path(text, sid)
    if p.exists():
        return read_wav(p)
    x, sr = synth_kokoro(text, sid)
    write_wav(p, x, sr)
    return x, sr
