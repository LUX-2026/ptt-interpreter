"""生成 tests/audio-golden/eval/ 的三段固定评测音频（Kokoro，合成语音，不入真实会议录音）。
由 scripts/gen-eval-corpus.sh 调用；环境变量 EVAL_WORK（Kokoro 模型目录的父目录）、EVAL_OUT（输出目录）由脚本给出。
产物：zh2en.wav / en2zh.wav / mixed.wav + manifest.json（参考转写、参考译文、术语表、应保留数字）。
"""
import json
import os
import sys

import numpy as np
import sherpa_onnx as so
import soundfile as sf

for _k in ("EVAL_WORK", "EVAL_OUT"):
    if not os.environ.get(_k):
        sys.exit(f"缺环境变量 {_k}。请运行 bash scripts/gen-eval-corpus.sh")

K = os.path.join(os.environ["EVAL_WORK"], "kokoro-int8-multi-lang-v1_1")
if not os.path.isdir(K):
    sys.exit(f"缺 Kokoro 模型目录 {K}。下一步：bash scripts/fetch-models.sh && bash scripts/eval-env.sh")

cfg = so.OfflineTtsConfig(
    model=so.OfflineTtsModelConfig(
        kokoro=so.OfflineTtsKokoroModelConfig(
            model=f"{K}/model.int8.onnx",
            voices=f"{K}/voices.bin",
            tokens=f"{K}/tokens.txt",
            data_dir=f"{K}/espeak-ng-data",
            dict_dir=f"{K}/dict",
            lexicon=f"{K}/lexicon-us-en.txt,{K}/lexicon-zh.txt",
        ),
        num_threads=4,
    )
)
tts = so.OfflineTts(cfg)

OUT = os.environ["EVAL_OUT"]
os.makedirs(OUT, exist_ok=True)
SR = 24000


def synth(text, sid):
    a = tts.generate(text, sid=sid, speed=1.0)
    return np.array(a.samples, dtype=np.float32)


def save(name, parts):
    """parts: [(text, sid)]，段间补 250ms 静音；写 24kHz 单声道 wav。"""
    gap = np.zeros(int(SR * 0.25), dtype=np.float32)
    chunks = []
    for i, (text, sid) in enumerate(parts):
        if i:
            chunks.append(gap)
        chunks.append(synth(text, sid))
    x = np.concatenate(chunks)
    sf.write(os.path.join(OUT, name), x, SR)
    return x


ZH_A, ZH_B = 3, 11  # Kokoro 内置中文音色
EN_A, EN_B = 30, 25

save("zh2en.wav", [("请在明天会议开始之前把报告发给我，预算是百分之十。", ZH_A)])
save("en2zh.wav", [("The product launch is on October fifteen. Our team needs three more people.", EN_A)])
save(
    "mixed.wav",
    [
        ("我们这个季度的收入增长了百分之十二，", ZH_B),
        ("and customer churn dropped by two points.", EN_B),
    ],
)

manifest = [
    {
        "file": "zh2en.wav",
        "lang": "zh",
        "ref": "请在明天会议开始之前把报告发给我，预算是百分之十。",
        "ref_translation": "Please send me the report before the meeting starts tomorrow. The budget is 10 percent.",
        "glossary": [["报告", "report"], ["会议", "meeting"], ["明天", "tomorrow"]],
        "numbers": ["10"],
    },
    {
        "file": "en2zh.wav",
        "lang": "en",
        "ref": "The product launch is on October fifteen. Our team needs three more people.",
        "ref_translation": "产品发布定在 10 月 15 日，我们团队还需要三个人。",
        "glossary": [["launch", "发布"], ["team", "团队"]],
        "numbers": ["15", "3"],
    },
    {
        "file": "mixed.wav",
        "lang": "mixed",
        "ref": "我们这个季度的收入增长了百分之十二，and customer churn dropped by two points.",
        "ref_translation": "Our revenue grew 12 percent this quarter, and customer churn dropped by 2 points.",
        "glossary": [["收入", "revenue"], ["季度", "quarter"], ["customer churn", "customer churn"]],
        "numbers": ["12", "2"],
    },
]

dst = os.path.join(OUT, "manifest.json")
tmp = f"{dst}.tmp.{os.getpid()}"
try:
    with open(tmp, "w", encoding="utf-8") as fh:
        json.dump(manifest, fh, ensure_ascii=False, indent=1)
        fh.write("\n")
    os.replace(tmp, dst)
finally:
    if os.path.exists(tmp):
        os.remove(tmp)
print(f"wrote {len(manifest)} clips -> {OUT}")
