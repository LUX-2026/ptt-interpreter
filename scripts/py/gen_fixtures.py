import json, sys, numpy as np, soundfile as sf, sherpa_onnx as so, os
# 环境变量由 scripts/gen-fixtures.sh 提供；直接运行本文件时给出明确提示而不是 KeyError
for _k in ("EVAL_WORK","FIX_DIR"):
    if not os.environ.get(_k): sys.exit(f"缺环境变量 {_k}。请运行 bash scripts/gen-fixtures.sh（它会准备评测环境并设置变量）")
K=os.environ["EVAL_WORK"]+"/kokoro-int8-multi-lang-v1_1"
if not os.path.isdir(K): sys.exit(f"缺 Kokoro 模型目录 {K}。下一步：bash scripts/fetch-models.sh && bash scripts/eval-env.sh")
cfg=so.OfflineTtsConfig(model=so.OfflineTtsModelConfig(kokoro=so.OfflineTtsKokoroModelConfig(
 model=f"{K}/model.int8.onnx",voices=f"{K}/voices.bin",tokens=f"{K}/tokens.txt",data_dir=f"{K}/espeak-ng-data",
 dict_dir=f"{K}/dict",lexicon=f"{K}/lexicon-us-en.txt,{K}/lexicon-zh.txt"),num_threads=4))
tts=so.OfflineTts(cfg)
print("speakers",tts.num_speakers)
ZH=["请在明天会议开始之前把报告发给我","我们需要把预算增加百分之十","这个方案的风险主要在交付时间","下周三下午我们再确认一次进度","客户希望下个月就能看到演示版本","技术团队已经完成了接口联调"]
EN=["Please send the report before the meeting starts tomorrow","We need to increase the budget by ten percent","The main risk of this plan is the delivery date","We should confirm the progress again next Wednesday afternoon","The customer wants to see a demo next month","The engineering team has finished the integration"]
SPK={"A":3,"B":11,"C":25}  # sid 由 Kokoro 内置音色决定
os.makedirs(os.environ["FIX_DIR"],exist_ok=True)
def synth(t,sid):
    a=tts.generate(t,sid=sid,speed=1.0); return np.array(a.samples,dtype=np.float32),a.sample_rate
items=[]
for lang,T in (("zh",ZH),("en",EN)):
    for i,t in enumerate(T):
        spk=list(SPK)[i%3]; x,sr=synth(t,SPK[spk])
        n=f"{lang}_{i}_{spk}.wav"; sf.write(f"{os.environ['FIX_DIR']}/{n}",x,sr)
        items.append(dict(file=n,lang=lang,speaker=spk,text=t,sr=sr))
# 先写临时文件再原子替换，中途失败不会留下写了一半的 expected.json
_dst=os.environ["FIX_DIR"]+"/expected.json"; _tmp=_dst+f".tmp.{os.getpid()}"
try:
    with open(_tmp,"w") as fh: json.dump(items,fh,ensure_ascii=False,indent=1)
    os.replace(_tmp,_dst)
finally:
    if os.path.exists(_tmp): os.remove(_tmp)
print(len(items))
