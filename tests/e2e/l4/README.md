# tests/e2e/l4 — e2e L4 真实外联层（默认关闭）

本目录是 e2e L4（真实外联层）骨架。入口、边界与门禁隔离见 `tests/e2e/README.md`。

- 入口：`scripts/e2e.sh --level l4` 必须同时设置 `PTT_E2E_CLOUD=1`；`--level all` 永不包含 l4。
- 报告：`level=l4`，由 `ptt_e2e.aggregate --level l4 --expect l4` 合并；`ptt_e2e.gate` 不读取 l4。
- 当前内容：`conftest.py`（opt-in 兜底 + 只读预检）、`test_skeleton.py`（`L4-skeleton`，只断言报告/预检接线，不联网、不出声）、`test_c1_cloud_listen.py`（`C1` 纯云端旁听，真实 ADC/网络，agent 不执行，真跑待用户授权）、`test_c2_cloud_speak.py`（`C2` 纯云端发言（Gemini live），BlackHole 2ch 录回，agent 不执行，真跑待用户授权）、`test_c3_local_llm_magpie.py`（`C3` 本地 ASR + 本机 magpie 文本 LLM，回环，agent 不执行，真跑待用户授权）。
- 所有用例必须复用 L3 的 AppDriver/Recorder/度量。共享支持见 `ptt_e2e/l4_support.py`（配置种子、`usage` 只读、语言判定、云端事件等待、录回起止判定）。
