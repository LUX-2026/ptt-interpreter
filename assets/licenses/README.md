# 随包第三方许可文本

本目录是**随应用安装包一起分发**的第三方模型/语料许可正文与署名。`scripts/build-dmg.sh` 在构建时把整个目录复制进 app bundle 的 `Contents/Resources/licenses/`（轻量包与完整包都带；许可文本不随模型取舍，因为 `vits-vctk` 与 `MeloTTS` 是必需模型）。

| 文件 | 组件 | 许可 | 版权方 / 署名 | 来源 | 在本产品中的用途 |
|---|---|---|---|---|---|
| `Apache-2.0.txt` | Apache License 2.0 标准全文 | Apache-2.0 | Apache Software Foundation | https://www.apache.org/licenses/LICENSE-2.0.txt （经 apache/httpd 仓库 LICENSE 取得） | `vits-vctk` 转换模型（csukuangfj/vits-vctk）的代码/模型许可；同文本也覆盖本产品使用的其它 Apache-2.0 组件 |
| `VCTK-CC-BY-4.0.txt` | CSTR VCTK Corpus（version 0.92）+ CC BY 4.0 全文 | CC BY 4.0 | Junichi Yamagishi, Christophe Veaux, Kirsten MacDonald；Centre for Speech Technology Research（CSTR）, University of Edinburgh | https://datashare.ed.ac.uk/handle/10283/3443 （DOI 10.7488/ds/2645）；许可正文 https://creativecommons.org/licenses/by/4.0/legalcode.txt | 英文槽默认 TTS `vits-vctk` 的训练语料 |
| `MeloTTS-MIT.txt` | MeloTTS | MIT | Copyright (c) 2024 MyShell.ai | https://github.com/myshell-ai/MeloTTS/blob/main/LICENSE | 中文槽默认 TTS `vits-melo-tts-zh_en` |

说明：

- 许可正文逐字取自上述上游地址，未做改写；`VCTK-CC-BY-4.0.txt` 在 CC BY 4.0 全文前加了一段署名头部（语料名、作者、版本、DOI、来源），以满足 CC BY 4.0 的署名与来源要求。
- 这里的许可是**语音模型/语料**层面的；Rust/前端依赖与模型许可摘要见仓库根 `THIRD_PARTY_LICENSES.md`。
- 修改任何随包模型或新增随包语料时，必须同步本目录的文本与表格，以及 `THIRD_PARTY_LICENSES.md`。
