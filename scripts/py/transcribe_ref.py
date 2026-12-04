"""用项目本地 sherpa-onnx 模型（离线、不联网）转写一段参考音，打印一行文本。
用法：.cache/eval-venv/bin/python -I scripts/py/transcribe_ref.py <wav> [--engine xasr|sensevoice]
  xasr（默认）：.cache/models/sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05，自带标点与大小写，中英都可；
  sensevoice：.cache/models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17（仅作对照）。
模型目录可用 PTT_ASR_DIR 覆盖。输出是机器转写，须人工核对。
"""
import os
import sys

import numpy as np
import sherpa_onnx as so
import soundfile as sf

XASR = ".cache/models/sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05"
SENSE = ".cache/models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"


def load16k(path):
    x, sr = sf.read(path, dtype="float32")
    if x.ndim > 1:
        x = x.mean(axis=1)
    if sr != 16000:
        n = int(round(len(x) * 16000 / sr))
        x = np.interp(np.linspace(0, len(x) - 1, n), np.arange(len(x)), x).astype(np.float32)
    return np.ascontiguousarray(x)


def run_xasr(d, x):
    r = so.OnlineRecognizer.from_transducer(
        tokens=f"{d}/tokens.txt",
        encoder=f"{d}/encoder.int8.onnx",
        decoder=f"{d}/decoder.onnx",
        joiner=f"{d}/joiner.int8.onnx",
        num_threads=2,
        sample_rate=16000,
        feature_dim=80,
        decoding_method="greedy_search",
    )
    s = r.create_stream()
    x = np.concatenate([x, np.zeros(int(16000 * 0.8), np.float32)])
    for i in range(0, len(x), 1600):
        s.accept_waveform(16000, x[i : i + 1600])
        while r.is_ready(s):
            r.decode_stream(s)
    s.input_finished()
    while r.is_ready(s):
        r.decode_stream(s)
    res = r.get_result(s)
    return (res if isinstance(res, str) else res.text).strip()


def run_sense(d, x):
    r = so.OfflineRecognizer.from_sense_voice(
        model=f"{d}/model.int8.onnx", tokens=f"{d}/tokens.txt", use_itn=True, num_threads=2
    )
    s = r.create_stream()
    s.accept_waveform(16000, x)
    r.decode_stream(s)
    return s.result.text.strip()


def main():
    args = sys.argv[1:]
    if not args or args[0] in ("-h", "--help"):
        print(__doc__)
        return 0 if args else 2
    engine = args[args.index("--engine") + 1] if "--engine" in args else "xasr"
    x = load16k(args[0])
    if engine == "xasr":
        print(run_xasr(os.environ.get("PTT_ASR_DIR", XASR), x))
    elif engine == "sensevoice":
        print(run_sense(os.environ.get("PTT_ASR_DIR", SENSE), x))
    else:
        print(f"未知 --engine：{engine}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
