"""x-asr 流式 vs SenseVoice 离线：en/zh 错误率，噪声 clean/20/10/5dB，流式有无 0.5s 尾部静音。
用法：EVAL_WORK=.cache/eval-work python scripts/py/eval_asr_stream.py   末行 RESULT_JSON"""
import os, sys, json, re, numpy as np, soundfile as sf, sherpa_onnx as so, jiwer
from scipy.signal import resample_poly
if not os.environ.get("EVAL_WORK"): sys.exit("缺环境变量 EVAL_WORK（通常 .cache/eval-work）；先 bash scripts/eval-env.sh 并 source .cache/eval-venv/bin/activate")
if not os.path.isfile("tests/fixtures/synthetic/expected.json"): sys.exit("缺 tests/fixtures/synthetic/expected.json；先 bash scripts/gen-fixtures.sh（并在仓库根目录运行本脚本）")
W=os.environ["EVAL_WORK"]; items=json.load(open("tests/fixtures/synthetic/expected.json")); rng=np.random.default_rng(0)
def load(f):
    x,sr=sf.read("tests/fixtures/synthetic/"+f,dtype="float32"); return resample_poly(x,16000,sr).astype(np.float32) if sr!=16000 else x
def noisy(x,snr):
    if snr is None: return x
    n=rng.standard_normal(len(x)).astype(np.float32); n*=np.sqrt(np.mean(x**2)/(10**(snr/10)*np.mean(n**2))); return x+n
def norm(t,zh):
    t=re.sub(r"[^\w\s]","",t.lower()); return t.replace(" ","") if zh else " ".join(t.split())
S=f"{W}/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"
sv=so.OfflineRecognizer.from_sense_voice(model=f"{S}/model.int8.onnx",tokens=f"{S}/tokens.txt",use_itn=True,num_threads=4)
_xs=[d for d in os.listdir(W) if d.startswith("sherpa-onnx-x-asr")]
if not _xs: sys.exit(f"{W} 里没有 sherpa-onnx-x-asr* 流式识别模型：先 bash scripts/fetch-models.sh asr_stream，再把 .cache/models/ 下对应 .tar.bz2 解压到 {W}（eval-env.sh 默认不解压它）")
X=f"{W}/{_xs[0]}"
xr=so.OnlineRecognizer.from_transducer(tokens=f"{X}/tokens.txt",encoder=f"{X}/encoder.int8.onnx",decoder=f"{X}/decoder.onnx",joiner=f"{X}/joiner.int8.onnx",num_threads=4,sample_rate=16000,feature_dim=80,decoding_method="greedy_search")
def run_sv(x):
    s=sv.create_stream(); s.accept_waveform(16000,x); sv.decode_stream(s); return s.result.text
def run_x(x,tail):
    if tail: x=np.concatenate([x,np.zeros(int(16000*tail),np.float32)])
    s=xr.create_stream()
    for i in range(0,len(x),1600):
        s.accept_waveform(16000,x[i:i+1600])
        while xr.is_ready(s): xr.decode_stream(s)
    s.accept_waveform(16000,np.zeros(8000,np.float32)); s.input_finished()
    while xr.is_ready(s): xr.decode_stream(s)
    r=xr.get_result(s); return r if isinstance(r,str) else r.text
out={}
for snr in (None,20,10,5):
    acc={}
    for it in items:
        x=noisy(load(it["file"]),snr); zh=it["lang"]=="zh"; ref=norm(it["text"],zh)
        for name,f in (("sensevoice",run_sv),("xasr_tail0",lambda a:run_x(a,0)),("xasr_tail0.5",lambda a:run_x(a,0.5))):
            h=norm(f(x),zh); e=jiwer.cer(ref,h) if zh else jiwer.wer(ref,h); acc.setdefault((name,it["lang"]),[]).append(e)
    out[str(snr)]={f"{n}_{l}":round(float(np.mean(v)),3) for (n,l),v in acc.items()}
    print(snr,out[str(snr)],flush=True)
print("RESULT_JSON",json.dumps(out))
