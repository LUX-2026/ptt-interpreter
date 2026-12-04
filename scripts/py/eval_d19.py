"""T-0027 D19 评测：ASR 候选对比 + CAM++ 说话人聚类阈值标定（数据准备/识别/嵌入导出/打分）。
用法（仓库根目录；先 bash scripts/eval-env.sh 准备环境，再手动执行）：
  python -I scripts/py/eval_d19.py prep [--per-session 30]     # 解析标注 → segments.jsonl + ASR 抽样
  python -I scripts/py/eval_d19.py probe                       # CAM++ 维度与 is_ready 最短时长
  python -I scripts/py/eval_d19.py asr --model sensevoice|qwen3|fire_red|funasr_nano
  python -I scripts/py/eval_d19.py asr-report                  # 汇总各模型 CER/RTF/内存
  python -I scripts/py/eval_d19.py diar-dump                   # 抽 CAM++ 嵌入 → d19/emb/*.tsv（供 Rust 例程）
  python -I scripts/py/eval_d19.py diar-stats                  # 同人/异人余弦分布
  python -I scripts/py/eval_d19.py diar-naming                 # 命名回填 name_score 的同人/异人分布
  python -I scripts/py/eval_d19.py diar-short                  # 短段嵌入可靠性（min_embed_secs 依据）
  python -I scripts/py/eval_d19.py diar-score <rust输出.tsv> --max-overlap 0.1   # DER(oracle分段)/纯度/人数误差
环境：EVAL_WORK（默认 .cache/eval-work）；语料从 .cache/eval-data 抽样解压。
失败先看 CONTRIBUTING.md；缺模型/语料的报错里带“下一步”。所有输出落 $EVAL_WORK/d19/。
规范化口径（CER）：NFKC→小写→去 <...>/[...] 标注→cn2an 把中文数字转阿拉伯数字（两侧同样处理）→只保留字母/数字/汉字
（去标点与空白）；中文数据集按字符算 CER，英文合成集按空格分词算 WER。
"""
import os, sys, re, json, time, random, argparse, unicodedata, resource
import warnings
import numpy as np

warnings.filterwarnings("ignore")  # cn2an 对不规范数字串会 warn，噪声

W = os.environ.get("EVAL_WORK", ".cache/eval-work")
OUT = os.path.join(W, "d19")
ALI_FAR = f"{W}/ali/Eval_Ali/Eval_Ali_far"
ALI_NEAR = f"{W}/ali-near/Eval_Ali/Eval_Ali_near"
AS4 = f"{W}/aishell4/test"
SENSE = f"{W}/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"
CAMPP = os.environ.get("CAMPP", ".cache/models/3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx")


def die(msg):
    sys.exit(f"错误：{msg}")


def norm_text(t):
    import cn2an
    t = unicodedata.normalize("NFKC", t).lower()
    t = re.sub(r"<[^>]*>|\[[^\]]*\]", "", t)
    try:
        t = cn2an.transform(t, "cn2an")
    except Exception:
        pass
    return re.sub(r"[^\w]|_", "", t)


def norm_words(t):
    t = unicodedata.normalize("NFKC", t).lower()
    t = re.sub(r"[^\w\s]", "", t)
    return " ".join(t.split())


# ------------------------------------------------------------------ 标注解析
def read_tg(path):
    from praatio import textgrid
    tg = textgrid.openTextgrid(path, False)
    out = []
    for name in tg.tierNames:
        for s, e, t in tg.getTier(name).entries:
            if t and t.strip():
                out.append((name, float(s), float(e), t.strip()))
    return out


def overlap_ratio(seg, others):
    """others: 其他说话人的 (s,e) 列表（已按 s 排序）；返回被覆盖的比例。"""
    s, e = seg
    cov = []
    for a, b in others:
        if b <= s or a >= e:
            continue
        cov.append((max(a, s), min(b, e)))
    cov.sort()
    tot, cur = 0.0, None
    for a, b in cov:
        if cur is None or a > cur[1]:
            if cur:
                tot += cur[1] - cur[0]
            cur = [a, b]
        else:
            cur[1] = max(cur[1], b)
    if cur:
        tot += cur[1] - cur[0]
    return tot / max(e - s, 1e-6)


def sessions():
    """[(dataset, session, audio_path, textgrid_path)]。"""
    res = []
    for sid, aud in (("R8001_M8004", "MS801"), ("R8003_M8001", "MS801"), ("R8009_M8018", "MS809")):
        res.append(("ali", sid, f"{ALI_FAR}/audio_dir/{sid}_{aud}.wav", f"{ALI_FAR}/textgrid_dir/{sid}.TextGrid"))
    for sid in ("M_R003S01C01", "S_R003S02C01", "L_R004S02C01"):
        res.append(("as4", sid, f"{AS4}/wav/{sid}.flac", f"{AS4}/TextGrid/{sid}.TextGrid"))
    return res


def build_segments():
    segs = []
    for ds, sid, aud, tgp in sessions():
        for p in (aud, tgp):
            if not os.path.isfile(p):
                die(f"缺 {p}。下一步：先运行 bash scripts/eval-env.sh，再从 .cache/eval-data 抽样解压所需语料")
        items = read_tg(tgp)
        by_spk = {}
        for spk, s, e, t in items:
            by_spk.setdefault(spk, []).append((s, e))
        for k in by_spk:
            by_spk[k].sort()
        for spk, s, e, t in items:
            others = sorted(x for k, v in by_spk.items() if k != spk for x in v)
            ref = norm_text(t)
            segs.append(dict(ds=ds, session=sid, spk=spk, start=s, end=e, dur=e - s, text=t, ref=ref,
                             overlap=round(overlap_ratio((s, e), others), 4), audio=aud))
    return segs


def cmd_prep(a):
    os.makedirs(OUT, exist_ok=True)
    segs = build_segments()
    with open(f"{OUT}/segments.jsonl", "w") as f:
        for s in segs:
            f.write(json.dumps(s, ensure_ascii=False) + "\n")
    rng = random.Random(0)
    sample = []
    for ds, sid, _, _ in sessions():
        cand = [s for s in segs if s["session"] == sid and s["overlap"] < 0.1 and 1.5 <= s["dur"] <= 15 and len(s["ref"]) >= 4]
        pick = rng.sample(cand, min(a.per_session, len(cand)))
        pick.sort(key=lambda s: s["start"])
        for s in pick:
            sample.append(dict(s, cond="ali_far" if ds == "ali" else "as4_far"))
            if ds == "ali":
                near = f"{ALI_NEAR}/audio_dir/{sid}_N_{s['spk'].replace('N_', '')}.wav"
                if os.path.isfile(near):
                    sample.append(dict(s, cond="ali_near", audio=near))
    syn = "tests/fixtures/synthetic/expected.json"
    if os.path.isfile(syn):
        for it in json.load(open(syn)):
            sample.append(dict(ds="syn", session="synthetic", spk="tts", start=0, end=0, dur=0, text=it["text"],
                               ref=norm_text(it["text"]) if it["lang"] == "zh" else norm_words(it["text"]),
                               overlap=0, audio="tests/fixtures/synthetic/" + it["file"], cond="syn_" + it["lang"]))
    json.dump(sample, open(f"{OUT}/asr_sample.json", "w"), ensure_ascii=False)
    tot = {}
    for s in sample:
        tot[s["cond"]] = tot.get(s["cond"], 0) + 1
    clean = sum(1 for s in segs if s["overlap"] < 0.1 and s["dur"] >= 0.8)
    print(f"segments={len(segs)} clean(overlap<0.1,>=0.8s)={clean}；ASR 抽样={tot}")


# ------------------------------------------------------------------ 音频
def read_seg(path, start, end, ch=0):
    import soundfile as sf
    from scipy.signal import resample_poly
    with sf.SoundFile(path) as f:
        sr = f.samplerate
        f.seek(int(start * sr))
        n = int(max(end - start, 0) * sr) if end > start else -1
        x = f.read(n, dtype="float32", always_2d=True)
    x = x[:, min(ch, x.shape[1] - 1)]
    if sr != 16000:
        x = resample_poly(x, 16000, sr).astype(np.float32)
    return np.ascontiguousarray(x)


# ------------------------------------------------------------------ ASR
def make_recognizer(name, threads):
    import sherpa_onnx as so
    if name == "sensevoice":
        return so.OfflineRecognizer.from_sense_voice(model=f"{SENSE}/model.int8.onnx", tokens=f"{SENSE}/tokens.txt",
                                                      use_itn=True, num_threads=threads)
    if name == "qwen3":
        d = f"{W}/asr-qwen3/sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25"
        return so.OfflineRecognizer.from_qwen3_asr(conv_frontend=f"{d}/conv_frontend.onnx", encoder=f"{d}/encoder.int8.onnx",
                                                    decoder=f"{d}/decoder.int8.onnx", tokenizer=f"{d}/tokenizer", num_threads=threads)
    if name == "fire_red":
        d = f"{W}/asr-fire/sherpa-onnx-fire-red-asr2-ctc-zh_en-int8-2026-02-25"
        return so.OfflineRecognizer.from_fire_red_asr_ctc(model=f"{d}/model.int8.onnx", tokens=f"{d}/tokens.txt", num_threads=threads)
    if name == "funasr_nano":
        d = f"{W}/asr-nano/sherpa-onnx-funasr-nano-int8-2025-12-30"
        return so.OfflineRecognizer.from_funasr_nano(encoder_adaptor=f"{d}/encoder_adaptor.int8.onnx", llm=f"{d}/llm.int8.onnx",
                                                      embedding=f"{d}/embedding.int8.onnx", tokenizer=f"{d}/Qwen3-0.6B", num_threads=threads)
    die(f"未知模型 {name}")


def edit_stats(ref, hyp, words):
    import jiwer
    if not ref:
        return 0, 0
    r = ref.split() if words else list(ref)
    h = hyp.split() if words else list(hyp)
    if not r:
        return 0, 0
    o = jiwer.process_words(" ".join(r), " ".join(h)) if words else jiwer.process_characters(ref, hyp)
    return o.substitutions + o.deletions + o.insertions, len(r)


def cmd_asr(a):
    sp = f"{OUT}/asr_sample.json"
    if not os.path.isfile(sp):
        die("缺 asr_sample.json。下一步：python -I scripts/py/eval_d19.py prep")
    sample = json.load(open(sp))
    if a.limit:
        sample = sample[: a.limit]
    t0 = time.perf_counter()
    rec = make_recognizer(a.model, a.threads)
    load_s = time.perf_counter() - t0
    audio = []
    for s in sample:
        if s["ds"] == "syn":
            import soundfile as sf
            from scipy.signal import resample_poly
            x, sr = sf.read(s["audio"], dtype="float32")
            x = x if x.ndim == 1 else x[:, 0]
            x = resample_poly(x, 16000, sr).astype(np.float32) if sr != 16000 else x
        else:
            x = read_seg(s["audio"], s["start"], s["end"])
        audio.append(x)
    # 预热一次，避免首次编译/页缺失污染延迟
    st = rec.create_stream(); st.accept_waveform(16000, audio[0]); rec.decode_stream(st)
    rows, tot_dec, tot_dur = [], 0.0, 0.0
    for s, x in zip(sample, audio):
        st = rec.create_stream()
        st.accept_waveform(16000, x)
        t = time.perf_counter()
        rec.decode_stream(st)
        dt = time.perf_counter() - t
        hyp_raw = st.result.text
        words = s["cond"] == "syn_en"
        hyp = norm_words(hyp_raw) if words else norm_text(hyp_raw)
        err, n = edit_stats(s["ref"], hyp, words)
        dur = len(x) / 16000
        tot_dec += dt; tot_dur += dur
        rows.append(dict(cond=s["cond"], session=s["session"], dur=dur, dec=dt, err=err, n=n, ref=s["ref"], hyp=hyp))
    peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 1e6  # macOS：字节 → MB
    res = dict(model=a.model, threads=a.threads, load_s=round(load_s, 2), peak_rss_mb=round(peak, 0),
               rtf=round(tot_dec / tot_dur, 4), audio_s=round(tot_dur, 1), rows=rows)
    json.dump(res, open(f"{OUT}/asr_{a.model}.json", "w"), ensure_ascii=False)
    print(f"{a.model}: load={load_s:.1f}s RTF={res['rtf']} peakRSS={res['peak_rss_mb']}MB audio={tot_dur:.0f}s n={len(rows)}")


def cmd_asr_report(a):
    names = ["sensevoice", "qwen3", "fire_red", "funasr_nano"]
    res = {}
    for n in names:
        p = f"{OUT}/asr_{n}.json"
        if os.path.isfile(p):
            res[n] = json.load(open(p))
    conds = sorted({r["cond"] for v in res.values() for r in v["rows"]})
    print("| 模型 | " + " | ".join(conds) + " | 中文合计CER | RTF | 加载(s) | 峰值RSS(MB) | 段延迟p50/p95(s) |")
    print("|---|" + "---|" * (len(conds) + 5))
    for n, v in res.items():
        cells = []
        for c in conds:
            rs = [r for r in v["rows"] if r["cond"] == c]
            e, m = sum(r["err"] for r in rs), sum(r["n"] for r in rs)
            cells.append(f"{100 * e / max(m, 1):.1f}% (n={len(rs)})")
        zh = [r for r in v["rows"] if r["cond"] in ("ali_far", "ali_near", "as4_far")]
        e, m = sum(r["err"] for r in zh), sum(r["n"] for r in zh)
        d = sorted(r["dec"] for r in v["rows"])
        p50, p95 = d[len(d) // 2], d[int(len(d) * 0.95) - 1]
        print(f"| {n} | " + " | ".join(cells) + f" | {100 * e / max(m, 1):.1f}% | {v['rtf']} | {v['load_s']} | {int(v['peak_rss_mb'])} | {p50:.2f}/{p95:.2f} |")


    if "sensevoice" in res:
        rng = np.random.default_rng(0)
        zi = [i for i, r in enumerate(res["sensevoice"]["rows"]) if r["cond"] in ("ali_far", "ali_near", "as4_far")]
        base = res["sensevoice"]["rows"]
        print("\n中文三个条件合并的 CER 差（候选 - SenseVoice，百分点；对段落配对自助法 2000 次的 95% 区间；负=更好）：")
        for n, v in res.items():
            if n == "sensevoice":
                continue
            e = np.array([v["rows"][i]["err"] for i in zi]); b = np.array([base[i]["err"] for i in zi]); m = np.array([base[i]["n"] for i in zi])
            ds = []
            for _ in range(2000):
                k = rng.integers(0, len(zi), len(zi))
                ds.append(100 * (e[k].sum() - b[k].sum()) / max(m[k].sum(), 1))
            print(f"  {n}: {100 * (e.sum() - b.sum()) / m.sum():+.1f} [{np.percentile(ds, 2.5):+.1f}, {np.percentile(ds, 97.5):+.1f}]")


# ------------------------------------------------------------------ 说话人
def extractor():
    import sherpa_onnx as so
    if not os.path.isfile(CAMPP):
        die(f"缺 CAM++ 模型 {CAMPP}。下一步：bash scripts/fetch-models.sh")
    cfg = so.SpeakerEmbeddingExtractorConfig(model=CAMPP, num_threads=4)
    return so.SpeakerEmbeddingExtractor(cfg)


def embed(ex, x):
    st = ex.create_stream()
    st.accept_waveform(16000, x)
    st.input_finished()
    if not ex.is_ready(st):
        return None
    return np.array(ex.compute(st), dtype=np.float32)


def cmd_probe(a):
    ex = extractor()
    print("dim =", ex.dim)
    segs = [json.loads(l) for l in open(f"{OUT}/segments.jsonl")]
    base = next(s for s in segs if s["dur"] > 3 and s["overlap"] < 0.1)
    x = read_seg(base["audio"], base["start"], base["end"])
    for secs in (0.02, 0.05, 0.1, 0.2, 0.3, 0.5, 0.8, 1.0, 2.0):
        n = int(16000 * secs)
        e = embed(ex, x[:n])
        print(f"  {secs:5.2f}s -> {'ready, dim=%d' % len(e) if e is not None else 'NOT ready'}")


def cmd_diar_dump(a):
    segs = [json.loads(l) for l in open(f"{OUT}/segments.jsonl")]
    ex = extractor()
    os.makedirs(f"{OUT}/emb", exist_ok=True)
    for ds, sid, aud, _ in sessions():
        ss = [s for s in segs if s["session"] == sid and s["dur"] >= a.min_dur and s["overlap"] <= a.max_overlap]
        ss.sort(key=lambda s: s["start"])
        t0 = time.perf_counter()
        with open(f"{OUT}/emb/{ds}__{sid}.tsv", "w") as f:
            n = 0
            for s in ss:
                end = min(s["end"], s["start"] + 15.0)  # VAD max_speech=15s
                e = embed(ex, read_seg(aud, s["start"], end))
                if e is None:
                    continue
                f.write(f"{n}\t{s['start']:.3f}\t{end:.3f}\t{s['spk']}\t{s['overlap']}\t" + " ".join(f"{v:.6g}" for v in e) + "\n")
                n += 1
        print(f"{ds}__{sid}: {n} 段嵌入，{time.perf_counter() - t0:.0f}s")


def load_emb(path):
    rows = []
    for l in open(path):
        p = l.rstrip("\n").split("\t")
        rows.append(dict(idx=int(p[0]), s=float(p[1]), e=float(p[2]), spk=p[3], ov=float(p[4]),
                         v=np.array(p[5].split(), dtype=np.float32)))
    return rows


def cmd_diar_stats(a):
    for fn in sorted(os.listdir(f"{OUT}/emb")):
        rows = [r for r in load_emb(f"{OUT}/emb/{fn}") if r["ov"] <= a.max_overlap and r["e"] - r["s"] >= 1.0]
        V = np.stack([r["v"] / np.linalg.norm(r["v"]) for r in rows])
        sim = V @ V.T
        spk = np.array([r["spk"] for r in rows])
        same = spk[:, None] == spk[None, :]
        iu = np.triu_indices(len(rows), 1)
        s_same, s_diff = sim[iu][same[iu]], sim[iu][~same[iu]]
        # 最小误差阈值（成对判别，仅作量级参考）
        best = min(((np.mean(s_same < t) + np.mean(s_diff >= t)) / 2, t) for t in np.arange(0.2, 0.9, 0.01))
        q = lambda x: " ".join(f"{np.percentile(x, p):.2f}" for p in (5, 25, 50, 75, 95))
        print(f"{fn}: n={len(rows)} spk={len(set(spk))} 同人相似度分位(5/25/50/75/95)={q(s_same)}  异人={q(s_diff)}  "
              f"成对最优相似度阈值≈{best[1]:.2f}(等错误率={best[0]:.3f}；距离≈{1 - best[1]:.2f})")


def cmd_diar_naming(a):
    """命名回填：同人（前半场声纹 vs 后半场簇质心）与异人（跨会议/同会议不同人）质心余弦相似度分布 → name_score 上下界。"""
    prof, clus = {}, {}
    for fn in sorted(os.listdir(f"{OUT}/emb")):
        rows = [r for r in load_emb(f"{OUT}/emb/{fn}") if r["ov"] <= a.max_overlap and r["e"] - r["s"] >= 1.0]
        mid = len(rows) // 2
        for half, store in ((rows[:mid], prof), (rows[mid:], clus)):
            by = {}
            for r in half:
                by.setdefault(r["spk"], []).append(r["v"] / np.linalg.norm(r["v"]))
            for k, v in by.items():
                if len(v) >= 3:
                    m = np.mean(v, axis=0)
                    store[(fn, k)] = m / np.linalg.norm(m)
    gen, imp_same, imp_cross = [], [], []
    for (fp, kp), vp in prof.items():
        for (fc, kc), vc in clus.items():
            sim = float(vp @ vc)
            if (fp, kp) == (fc, kc):
                gen.append(sim)
            elif fp == fc:
                imp_same.append(sim)
            elif "R003" in fp and "R003" in fc:
                continue  # AISHELL-4 同一房间(R003)不同场次可能是同一批人，不能当“异人”
            else:
                imp_cross.append(sim)
    q = lambda x: " ".join(f"{np.percentile(x, p):.2f}" for p in (0, 5, 50, 95, 99, 100))
    print(f"同人(n={len(gen)}) 分位(min/5/50/95/99/max)={q(gen)}")
    print(f"异人·同会议(n={len(imp_same)})={q(imp_same)}")
    print(f"异人·跨会议(n={len(imp_cross)})={q(imp_cross)}")
    imp = imp_same + imp_cross
    for t in np.arange(0.30, 0.91, 0.05):
        print(f"  score>={t:.2f}: 同人通过率={np.mean(np.array(gen) >= t):.2f}  异人误配率={np.mean(np.array(imp) >= t):.4f}")


def cmd_diar_short(a):
    """截取同一段的前 L 秒做嵌入，看最近质心的说话人识别正确率随 L 的变化（min_embed_secs 依据）；也报 is_ready 的最短长度。"""
    ex = extractor()
    aud = {sid: path for _, sid, path, _ in sessions()}
    rng = random.Random(0)
    lens = (0.3, 0.5, 0.8, 1.0, 1.5, 2.0, 3.0)
    ok = {L: [0, 0] for L in lens}
    for fn in sorted(os.listdir(f"{OUT}/emb")):
        sid = fn[:-4].split("__", 1)[1]
        rows = [r for r in load_emb(f"{OUT}/emb/{fn}") if r["ov"] <= 0.1 and r["e"] - r["s"] >= 2.0]
        if len(rows) < 8:
            continue
        spks = sorted({r["spk"] for r in rows})
        V = np.stack([r["v"] / np.linalg.norm(r["v"]) for r in rows])
        S = {k: V[[i for i, r in enumerate(rows) if r["spk"] == k]].sum(axis=0) for k in spks}
        N = {k: sum(1 for r in rows if r["spk"] == k) for k in spks}
        for i in rng.sample(range(len(rows)), min(60, len(rows))):
            r = rows[i]
            if r["e"] - r["s"] < 3.0:
                continue
            for L in lens:
                e = embed(ex, read_seg(aud[sid], r["s"], r["s"] + L))
                if e is None:
                    continue
                e = e / np.linalg.norm(e)
                best, bs = None, -9
                for k in spks:
                    c = S[k] - (V[i] if k == r["spk"] else 0)
                    n = N[k] - (1 if k == r["spk"] else 0)
                    if n < 1:
                        continue
                    c = c / np.linalg.norm(c)
                    if float(e @ c) > bs:
                        best, bs = k, float(e @ c)
                ok[L][0] += best == r["spk"]
                ok[L][1] += 1
    for L in lens:
        print(f"  前 {L:.1f}s：说话人识别正确率 {100 * ok[L][0] / max(ok[L][1], 1):.1f}% (n={ok[L][1]})")
    x = read_seg(next(iter(aud.values())), 100, 104)
    for secs in (0.0, 0.005, 0.01, 0.015, 0.02):
        e = embed(ex, x[: int(16000 * secs)])
        print(f"  is_ready({secs:.3f}s) = {e is not None}")


def der_metrics(ref_spk, labels, durs):
    from scipy.optimize import linear_sum_assignment
    refs = sorted(set(ref_spk))
    hyps = sorted(set(l for l in labels if l >= 0))
    tot = sum(durs)
    if not hyps:
        return 1.0, 0.0, len(refs), len(refs), 0, 0, len(refs)
    M = np.zeros((len(refs), len(hyps)))
    for r, l, d in zip(ref_spk, labels, durs):
        if l >= 0:
            M[refs.index(r), hyps.index(l)] += d
    ri, ci = linear_sum_assignment(-M)
    err = 1 - M[ri, ci].sum() / tot  # 时长加权说话人混淆率（oracle 分段：不含漏检/误检/重叠）
    purity = M.max(axis=0).sum() / tot
    # “主要说话人数”：占总语音时长 >=3% 的簇/真人（过滤零碎噪声簇，更接近用户看到的人数误差）
    kh = int((M.sum(axis=0) / tot >= 0.03).sum())
    kr = int((M.sum(axis=1) / tot >= 0.03).sum())
    return err, purity, len(hyps), len(refs), abs(kh - kr), kh, kr


def cmd_diar_score(a):
    sess = {}
    for fn in os.listdir(f"{OUT}/emb"):
        rows = [r for r in load_emb(f"{OUT}/emb/{fn}") if r["ov"] <= a.max_overlap]
        sess[fn[:-4]] = rows
    agg = {}
    for l in open(a.file):
        cfg, sid, labs = l.rstrip("\n").split("\t")
        rows = sess.get(sid)
        if rows is None:
            continue
        labels = [int(x) for x in labs.split(",")]
        if len(labels) != len(rows):
            die(f"{cfg} {sid}: 标签数 {len(labels)} ≠ 段数 {len(rows)}（--max-overlap 与 Rust 运行时不一致？）")
        e, p, k, kr, ke, kh, krm = der_metrics([r["spk"] for r in rows], labels, [r["e"] - r["s"] for r in rows])
        agg.setdefault(cfg, {})[sid] = (e, p, k, kr, ke, kh, krm)
    out = []
    for cfg, d in agg.items():
        per = lambda ds: [v for s, v in d.items() if s.startswith(ds)]
        row = dict(cfg=cfg)
        for ds in ("ali", "as4", "all"):
            vs = list(d.values()) if ds == "all" else per(ds)
            if vs:
                row[ds] = dict(der=float(np.mean([v[0] for v in vs])), pur=float(np.mean([v[1] for v in vs])),
                               kerr=float(np.mean([v[4] for v in vs])), k=[v[2] for v in vs], kref=[v[3] for v in vs],
                               kmaj=[v[5] for v in vs], kmaj_ref=[v[6] for v in vs])
        out.append(row)
    out.sort(key=lambda r: r["all"]["der"])
    json.dump(out, open(a.file.rsplit(".", 1)[0] + ".scored.json", "w"))
    print(f"配置数={len(out)}（按全体平均 DER(oracle 分段) 升序，前 {a.top} 个）")
    for r in out[: a.top]:
        g = r["all"]
        print(f"{r['cfg']:60s} DER={100 * g['der']:5.1f}% purity={g['pur']:.3f} 主要簇数误差均值={g['kerr']:.2f} "
              f"ali(DER {100 * r['ali']['der']:.1f}%) as4(DER {100 * r['as4']['der']:.1f}%) 簇数={g['k']}/真{g['kref']} 主要簇={g['kmaj']}/真{g['kmaj_ref']}")


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("prep"); p.add_argument("--per-session", type=int, default=30)
    sub.add_parser("probe")
    p = sub.add_parser("asr"); p.add_argument("--model", required=True); p.add_argument("--threads", type=int, default=4); p.add_argument("--limit", type=int, default=0)
    sub.add_parser("asr-report")
    p = sub.add_parser("diar-dump"); p.add_argument("--min-dur", type=float, default=0.8); p.add_argument("--max-overlap", type=float, default=1.0)
    p = sub.add_parser("diar-stats"); p.add_argument("--max-overlap", type=float, default=0.1)
    p = sub.add_parser("diar-naming"); p.add_argument("--max-overlap", type=float, default=0.1)
    sub.add_parser("diar-short")
    p = sub.add_parser("diar-score"); p.add_argument("file"); p.add_argument("--max-overlap", type=float, default=0.1); p.add_argument("--top", type=int, default=15)
    a = ap.parse_args()
    dict(prep=cmd_prep, probe=cmd_probe, asr=cmd_asr, **{"asr-report": cmd_asr_report, "diar-dump": cmd_diar_dump,
         "diar-stats": cmd_diar_stats, "diar-naming": cmd_diar_naming, "diar-short": cmd_diar_short, "diar-score": cmd_diar_score})[a.cmd](a)
