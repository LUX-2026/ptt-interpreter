"""三方方案评测（v2 卡 16）：同一批固定音频跑出 WER/CER、术语命中、数字保留与延迟 P50/P95。
口径见 spec/testing.md §三方方案评测与实时延迟指标。

用法（在 scripts/eval-env.sh 准备的 venv 中运行）：
  python -I scripts/py/eval_three_way.py --corpus tests/audio-golden/eval \
      --schemes local,gemini-translate,gemini-live,doubao-s2s \
      --log "$HOME/Library/Logs/com.local.tongchuanxiang/app.log" \
      --report .cache/eval-reports/report.md

- local：本机 SenseVoice（与产品同模型/同语言包）+ 配置里当前选用的翻译后端（OpenAI 兼容）；Key 只读不打印。
- gemini-*：装配属 04b，本脚本只登记「等 04b」，不产结论。
- doubao-*：「待 Key」，不产结论。
- 延迟：从应用日志最后一次 app started 之后的真实埋点汇聚（不在这里重新计时，也不用 mock 时钟）。
"""
import argparse
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request

import numpy as np
import sherpa_onnx as so
import soundfile as sf

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
DEFAULT_MODEL = os.path.join(
    ROOT, ".cache", "models", "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2025-09-09"
)
DEFAULT_CONFIG = os.path.expanduser(
    "~/Library/Application Support/com.local.tongchuanxiang/config.json"
)
DEFAULT_LOG = os.path.expanduser(
    "~/Library/Logs/com.local.tongchuanxiang/app.log"
)

# 延迟口径（与 apps/desktop/src-tauri/src/ipc_diag.rs 的常量一致）。
LATENCY_POINTS = [
    ("speak", "首字", "latency_speak_src_shown"),
    ("speak", "首译", "latency_speak_translated_draft_first"),
    ("speak", "出声", "latency_speak_vmic_first_write"),
    ("listen", "首字", "latency_draft_shown"),
    ("listen", "首译", "latency_translated_draft_first"),
]
MIN_SAMPLES = 3


# ───────────── 文本规范化与指标 ─────────────

PUNCT = re.compile(r"[^\w一-鿿]+", re.UNICODE)


def norm(text):
    return PUNCT.sub(" ", text.lower()).strip()


def edit_distance(a, b):
    if len(a) < len(b):
        a, b = b, a
    prev = list(range(len(b) + 1))
    for i, ca in enumerate(a, 1):
        cur = [i]
        for j, cb in enumerate(b, 1):
            cur.append(min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (ca != cb)))
        prev = cur
    return prev[-1]


def wer(ref, hyp):
    r, h = norm(ref).split(), norm(hyp).split()
    return edit_distance(r, h) / max(1, len(r))


def cer(ref, hyp):
    r = [c for c in norm(ref) if not c.isspace()]
    h = [c for c in norm(hyp) if not c.isspace()]
    return edit_distance(r, h) / max(1, len(r))


def term_hit(term, translation):
    if not term:
        return False
    if re.search(r"[一-鿿]", term):
        return term in translation
    return re.search(rf"(?<![A-Za-z]){re.escape(term)}(?![A-Za-z])", translation, re.I) is not None


def number_kept(num, translation):
    """按数值判定（数字/英文数词/中文数词都归一），不是只看数字字形。"""
    return num in numeral_values(translation)


EN_NUM = {
    "zero": 0, "one": 1, "two": 2, "three": 3, "four": 4, "five": 5, "six": 6,
    "seven": 7, "eight": 8, "nine": 9, "ten": 10, "eleven": 11, "twelve": 12,
    "thirteen": 13, "fourteen": 14, "fifteen": 15, "sixteen": 16,
    "seventeen": 17, "eighteen": 18, "nineteen": 19, "twenty": 20,
    "thirty": 30, "forty": 40, "fifty": 50, "sixty": 60, "seventy": 70,
    "eighty": 80, "ninety": 90,
}
CN_DIGIT = {"零": 0, "〇": 0, "一": 1, "二": 2, "两": 2, "三": 3, "四": 4,
            "五": 5, "六": 6, "七": 7, "八": 8, "九": 9}
CN_UNIT = {"十": 10, "百": 100, "千": 1000, "万": 10000}


def cn_numbers(text):
    out = set()
    i = 0
    while i < len(text):
        if text[i] not in CN_DIGIT and text[i] not in CN_UNIT:
            i += 1
            continue
        total = section = number = 0
        seen = False
        while i < len(text) and (text[i] in CN_DIGIT or text[i] in CN_UNIT):
            ch = text[i]
            if ch in CN_DIGIT:
                number = CN_DIGIT[ch]
            else:
                unit = CN_UNIT[ch]
                if unit == 10000:
                    section = (section + number) * unit
                    total += section
                    section = 0
                else:
                    section += (number or 1) * unit
                number = 0
            seen = True
            i += 1
        if seen:
            val = total + section + number
            if val > 0:
                out.add(str(val))
    return out


def numeral_values(text):
    out = set(re.findall(r"\d+", text))
    for word in re.findall(r"[A-Za-z]+", text.lower()):
        if word in EN_NUM:
            out.add(str(EN_NUM[word]))
    out |= cn_numbers(text)
    return out


# ───────────── 识别（本机 SenseVoice） ─────────────


def make_asr(model_dir):
    if not os.path.isdir(model_dir):
        sys.exit(f"缺 SenseVoice 模型目录 {model_dir}。下一步：bash scripts/fetch-models.sh")
    return so.OfflineRecognizer.from_sense_voice(
        model=f"{model_dir}/model.int8.onnx",
        tokens=f"{model_dir}/tokens.txt",
        num_threads=2,
        language="auto",
        use_itn=True,
    )


def read_wav(path):
    x, sr = sf.read(path, dtype="float32", always_2d=False)
    if x.ndim > 1:
        x = x.mean(axis=1)
    if sr != 16000:
        n = int(len(x) * 16000 / sr)
        x = np.interp(np.arange(n) * sr / 16000, np.arange(len(x)), x).astype(np.float32)
    return x


def transcribe(rec, wav):
    s = rec.create_stream()
    s.accept_waveform(16000, wav)
    rec.decode_stream(s)
    return s.result.text.strip()


# ───────────── 翻译（当前配置的 OpenAI 兼容后端） ─────────────


def load_translators(cfg_path):
    """返回可用的 OpenAI 兼容后端列表（当前主后端在前）。Key 只在内存里，绝不打印。"""
    try:
        with open(cfg_path, encoding="utf-8") as fh:
            cfg = json.load(fh)
    except OSError:
        return [], "读不到应用配置（还没启动过同传箱？）"
    task = (cfg.get("llm", {}).get("tasks", {}) or {}).get("translate", {}) or {}
    name = task.get("primary")
    backends = cfg.get("llm", {}).get("backends") or {}
    lang = cfg.get("lang", {}) or {}
    ordered = []
    if name in backends:
        ordered.append(name)
    ordered += [n for n in sorted(backends) if n not in ordered]
    out = []
    for n in ordered:
        b = backends[n]
        key = b.get("api_key") or os.environ.get("OPENAI_API_KEY") or ""
        base = (b.get("base_url") or "").rstrip("/")
        model = b.get("model") or ""
        if key and base and model:
            out.append(
                {
                    "name": n,
                    "base": base,
                    "model": model,
                    "key": key,
                    "mine": lang.get("mine", "zh"),
                    "peer": lang.get("peer", "en"),
                    "note": (
                        f"应用主翻译是 `{name}`；本报告质量用 LLM 后端 `{n}` 测"
                        if name not in backends or name == "system_mt"
                        else ""
                    ),
                }
            )
    if not out:
        return [], "翻译后端未配置（设置 → AI 服务）"
    return out, None


SYSTEM = (
    "You are a professional simultaneous interpreter. Translate the user's utterance into {dst}. "
    "Keep every number exactly, keep terminology consistent, and output only the translation."
)


def translate(tr, text, src_lang):
    dst = tr["peer"] if src_lang != tr["peer"] else tr["mine"]
    body = json.dumps(
        {
            "model": tr["model"],
            "temperature": 0,
            "seed": 42,
            "messages": [
                {"role": "system", "content": SYSTEM.format(dst=dst)},
                {"role": "user", "content": text},
            ],
        }
    ).encode()
    req = urllib.request.Request(
        tr["base"] + "/chat/completions",
        data=body,
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {tr['key']}",
        },
        method="POST",
    )
    t0 = time.monotonic()
    try:
        with urllib.request.urlopen(req, timeout=90) as r:
            data = json.loads(r.read())
    except urllib.error.HTTPError as e:
        # 只报状态码，不回显响应体/请求头（可能含服务商内部信息）。
        return None, round((time.monotonic() - t0) * 1000), f"HTTP_{e.code}"
    except (urllib.error.URLError, TimeoutError, ValueError) as e:
        # 不回显请求头/Key，只报错误类型。
        return None, round((time.monotonic() - t0) * 1000), type(e).__name__
    ms = round((time.monotonic() - t0) * 1000)
    try:
        return data["choices"][0]["message"]["content"].strip(), ms, None
    except (KeyError, IndexError, TypeError):
        return None, ms, "bad_response"


# ───────────── 延迟（真实日志） ─────────────


def nearest_rank(sorted_ms, p):
    if not sorted_ms:
        return None
    idx = max(1, (p * len(sorted_ms) + 99) // 100) - 1
    return sorted_ms[min(idx, len(sorted_ms) - 1)]


def read_latency(log_path):
    if not os.path.isfile(log_path):
        return {}, 0
    with open(log_path, encoding="utf-8", errors="replace") as fh:
        lines = fh.readlines()
    start = 0
    for i in range(len(lines) - 1, -1, -1):
        if '"app started"' in lines[i]:
            start = i + 1
            break
    out = {}
    for direction, label, stage in LATENCY_POINTS:
        vals = []
        for line in lines[start:]:
            try:
                d = json.loads(line)
            except ValueError:
                continue
            f = d.get("fields", {})
            if f.get("stage") == stage and isinstance(f.get("ms"), int):
                vals.append(f["ms"])
        vals.sort()
        out[(direction, label)] = vals
    return out, max(0, len(lines) - start)


def fmt_ms(v):
    return "—" if v is None else (f"{v} ms" if v < 1000 else f"{v / 1000:.2f} s")


# ───────────── 主流程 ─────────────


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--corpus", default="tests/audio-golden/eval")
    ap.add_argument("--schemes", default="local,gemini-translate,gemini-live,doubao-s2s,doubao-s2t")
    ap.add_argument("--log", default=DEFAULT_LOG)
    ap.add_argument("--config", default=DEFAULT_CONFIG)
    ap.add_argument("--report", required=True)
    a = ap.parse_args()

    manifest = json.load(open(os.path.join(a.corpus, "manifest.json"), encoding="utf-8"))
    schemes = [s.strip() for s in a.schemes.split(",") if s.strip()]
    cands, tr_reason = load_translators(a.config)
    tr = None
    for cand in cands:
        probe, pms, perr = translate(cand, "你好，这是一次测试。", "zh")
        if probe:
            cand["probe_ms"] = pms
            tr = cand
            break
        tr_reason = f"后端 `{cand['name']}` 连接失败（{perr}）"
    rec = make_asr(DEFAULT_MODEL)

    rows = []
    local_quality = []
    for item in manifest:
        wav = read_wav(os.path.join(a.corpus, item["file"]))
        hyp = transcribe(rec, wav)
        err = wer(item["ref"], hyp) if item["lang"] == "en" else cer(item["ref"], hyp)
        metric = "WER" if item["lang"] == "en" else "CER"
        trans = None
        tr_err = None
        if tr:
            trans, _, tr_err = translate(tr, hyp, item["lang"])
        if trans:
            hits = sum(term_hit(t, trans) for _, t in item["glossary"])
            term_rate = hits / max(1, len(item["glossary"]))
            kept = sum(number_kept(n, trans) for n in item["numbers"])
            num_rate = kept / max(1, len(item["numbers"]))
        else:
            term_rate = num_rate = None
        if tr and not trans:
            tr_reason = f"翻译调用失败（{tr_err}）"
        local_quality.append((item, hyp, trans, err, metric, term_rate, num_rate))

    for scheme in schemes:
        if scheme == "local":
            for item, hyp, trans, err, metric, term_rate, num_rate in local_quality:
                rows.append(
                    {
                        "scheme": "本地腿",
                        "clip": item["file"],
                        "metric": f"{metric} {err:.3f}",
                        "term": "—" if term_rate is None else f"{term_rate:.3f}",
                        "num": "—" if num_rate is None else f"{num_rate:.3f}",
                        "note": "" if trans else f"译文指标跳过：{tr_reason}",
                    }
                )
        elif scheme.startswith("gemini"):
            rows.append({"scheme": f"Gemini · {scheme.split('-', 1)[1]}", "clip": "—", "metric": "—", "term": "—", "num": "—", "note": "等 04b 装配，不产结论"})
        elif scheme.startswith("doubao"):
            rows.append({"scheme": f"豆包 · {scheme.split('-', 1)[1]}", "clip": "—", "metric": "—", "term": "—", "num": "—", "note": "待 Key，不产结论"})

    latency, session_lines = read_latency(a.log)

    os.makedirs(os.path.dirname(os.path.abspath(a.report)), exist_ok=True)
    with open(a.report, "w", encoding="utf-8") as fh:
        fh.write("# 三方方案评测报告（v2 卡 16）\n\n")
        fh.write(f"生成时间：`{time.strftime('%Y-%m-%d %H:%M:%S')}`\n\n")
        fh.write("口径：`spec/testing.md` §三方方案评测与实时延迟指标。没有数据不宣称更好。\n\n")
        fh.write("## 文本指标\n\n")
        fh.write("| 方案 | 音频 | 识别（WER/CER） | 术语命中 | 数字保留 | 备注 |\n|---|---|---|---|---|---|\n")
        for r in rows:
            fh.write(f"| {r['scheme']} | {r['clip']} | {r['metric']} | {r['term']} | {r['num']} | {r['note']} |\n")
        fh.write("\n")
        if not tr:
            fh.write(f"本地腿译文指标未出：{tr_reason}。只报了识别质量，不据此下「谁更准」的结论。\n\n")
        else:
            fh.write(f"本地腿翻译后端：`{tr['name']}`（Key 不落报告）。{tr.get('note', '')}\n\n")
        fh.write("## 延迟（真实链路日志，最近一次启动）\n\n")
        fh.write(f"本场日志行数：{session_lines}。少于 {MIN_SAMPLES} 个样本不出数。\n\n")
        fh.write("| 方向 | 点 | n | P50 | P95 |\n|---|---|---|---|---|\n")
        for (direction, label, _), vals in [(p, latency.get((p[0], p[1]), [])) for p in LATENCY_POINTS]:
            n = len(vals)
            if n >= MIN_SAMPLES:
                fh.write(f"| {direction} | {label} | {n} | {fmt_ms(nearest_rank(vals, 50))} | {fmt_ms(nearest_rank(vals, 95))} |\n")
            else:
                fh.write(f"| {direction} | {label} | {n} | — | — |\n")
        fh.write("\n> 延迟来自产品真实链路的 `ms` 埋点；本脚本不重新计时。\n")
    print(f"report -> {a.report}")
    for r in rows:
        print(f"{r['scheme']}\t{r['clip']}\t{r['metric']}\tterm={r['term']}\tnum={r['num']}\t{r['note']}")


if __name__ == "__main__":
    main()
