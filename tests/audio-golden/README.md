# tests/audio-golden — 入 git 的小体积测试音频

只放**小样本、来源与许可清楚**的音频（`.gitignore` 对 `*.wav` 的例外只开给本目录）。每个 wav 配一个同名 `.json`，写明语种、文本、来源、许可与用途。

| 文件 | 用途 | 来源/许可 |
|---|---|---|
| `m3a_zh_request.wav`（+`.json`） | e2e M3-a：当作“我的麦克风”说的一句中文（约 5 秒，24 kHz） | 本项目用 Kokoro-82M（Apache-2.0）合成的语音，原样复制自 `tests/fixtures/synthetic/zh_0_A.wav` |
| `eval/zh2en.wav`、`eval/en2zh.wav`、`eval/mixed.wav`（共用 `eval/manifest.json`） | v2 卡 16 三方评测：中→英、英→中、中英混说各一段（24 kHz）；`manifest.json` 给参考转写、参考译文、术语表与应保留数字 | 本项目用 Kokoro-82M（Apache-2.0）合成（`bash scripts/gen-eval-corpus.sh`，音色与文本在脚本里）；不是真人录音 |
| `lid/zh.wav`、`lid/en.wav`（各带 `.json`） | SenseVoice 内置 LID 固定夹具（16 kHz 单声道，约 3.5/2.5 秒）：`crates/asr/tests/lid.rs` 断言标签 zh/en 且文本 CER 不劣于参考 | 同上，由 `m3a_zh_request.wav` 与 `tests/fixtures/synthetic/en_0_A.wav` 线性重采样到 16 kHz 后截取前 5 秒；Kokoro-82M（Apache-2.0）合成，无第三方录音 |

加新样本：优先用 `scripts/gen-fixtures.sh` / `scripts/gen-eval-corpus.sh` 的合成语音（无版权/个人声音问题），体积控制在几百 KB 内；不要放真人录音，除非有明确授权并写进 `.json`。
