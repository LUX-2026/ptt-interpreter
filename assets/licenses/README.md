# 随包第三方许可文本

本目录是**随应用安装包一起分发**的第三方模型/语料许可正文与署名。`scripts/build-dmg.sh` 在构建时把整个目录复制进 app bundle 的 `Contents/Resources/licenses/`，并在同一目录生成 `third-party-notices.html`（模型署名表 + 许可正文 + Rust 生产依赖正文）；最小包与推荐包都带。许可文本不随模型取舍，因为 `vits-vctk` 与 `MeloTTS` 是推荐包成员（计划内），且最小包也要能说明将来可下载的模型。

| 文件 | 组件 | 许可 | 版权方 / 署名 | 来源 | 在本产品中的用途 |
|---|---|---|---|---|---|
| `Apache-2.0.txt` | Apache License 2.0 标准全文 | Apache-2.0 | Apache Software Foundation | https://www.apache.org/licenses/LICENSE-2.0.txt （经 apache/httpd 仓库 LICENSE 取得） | X-ASR、ct-punc、CAM++、Kokoro 与 `vits-vctk` 转换模型的许可；同文本也覆盖本产品使用的其它 Apache-2.0 组件 |
| `Silero-MIT.txt` | Silero VAD | MIT | Copyright (c) 2020-present Silero Team | https://github.com/snakers4/silero-vad/blob/master/LICENSE | 语音活动检测 `vad`；保留版权声明与 MIT 全文 |
| `FunASR-Model-License-1.1.txt` | FunASR Model License 1.1 | LicenseRef-FunASR-Model-License-1.1 | Copyright © FunAudioLLM / FunASR contributors | https://github.com/modelscope/FunASR/blob/main/MODEL_LICENSE | SenseVoice-Small `asr` 权重许可（代码 MIT）；协议 2.2 要求注明出处、作者并保留模型名称 |
| `VCTK-CC-BY-4.0.txt` | CSTR VCTK Corpus（version 0.92）+ CC BY 4.0 全文 | CC BY 4.0 | Junichi Yamagishi, Christophe Veaux, Kirsten MacDonald；Centre for Speech Technology Research（CSTR）, University of Edinburgh | https://datashare.ed.ac.uk/handle/10283/3443 （DOI 10.7488/ds/2645）；许可正文 https://creativecommons.org/licenses/by/4.0/legalcode.txt | 英文槽默认 TTS `vits-vctk` 的训练语料 |
| `MeloTTS-MIT.txt` | MeloTTS | MIT | Copyright (c) 2024 MyShell.ai | https://github.com/myshell-ai/MeloTTS/blob/main/LICENSE | 中文槽默认 TTS `vits-melo-tts-zh_en` |

说明：

- 许可正文逐字取自上述上游地址，未做改写；`VCTK-CC-BY-4.0.txt` 在 CC BY 4.0 全文前加了一段署名头部（语料名、作者、版本、DOI、来源），以满足 CC BY 4.0 的署名与来源要求。
- `third-party-notices.html` 由 `bash scripts/gen-licenses.sh --notices` 生成，**不手改**；模型署名来自 `spec/models-manifest.json` 的 `license` 对象，正文来自本目录、`cargo-about` 读取的 Rust 依赖 LICENSE 文件，以及前端 `node_modules` 中各包的 LICENSE 文件（按内容去重；少数包未随附 LICENSE 时在文末如实列出上游仓库）。
- `driver`（BlackHole 官方 pkg）**不在本安装包内分发**，因此没有 `LicenseRef-BlackHole-*` 正文文件；notices 只保留归属行、上游链接与“不得再分发”说明。
- 这里的许可是**语音模型/语料**层面的；Rust/前端依赖与模型许可摘要见仓库根 `THIRD_PARTY_LICENSES.md`。
- 修改任何随包模型或新增随包语料时，必须同步本目录的文本与表格、`spec/models-manifest.json` 的 `license` 对象，以及 `THIRD_PARTY_LICENSES.md`；`scripts/gen-licenses.sh --check-docs` 会拦住三方不一致。
