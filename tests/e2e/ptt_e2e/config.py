"""e2e 判据共享常量：L1 与 L3 必须 import 同一份，避免两侧各写一个数字、一起改错（R-04）。

阈值数值仍以 `tests/e2e/thresholds.toml` 为准；这里放**用例内、引擎无关**的强制断言常量。
M4-b 的两条断言互补，覆盖 `voiced_span_ms` 的两个盲区：
- `M4B_MIN_VOICED_RATIO`：录回有声跨度 / 夹具源句有声跨度，抓“尾部被削掉/只播了一小段”；
  0.6 的实测依据：20 轮比值 0.688–0.906，0.8 会红 12 轮，原因是
  Kokoro 跳过识别错词，属 N-1057 模型天花板）。
- `M4B_MAX_RECORDED_SILENCE_RATIO`：首个有声到最后一个有声之间的静音窗口占比，抓“中间挖掉一段”
  （跨度不变，但句子被截成两段）。20 轮基线 n=20、min 0.0345、中位 0.0417、max 0.0455、σ 0.00434，
  max + 3σ ≈ 0.0585 → 0.06。`thresholds.toml` 的 `[m4b.recorded_silence_ratio]` 必须与之相等，
  L1 有漂移守卫（`test_m4b_silence_ratio_threshold_is_mandatory_and_matches_shared_constant`）。
"""

from __future__ import annotations

M4B_MIN_VOICED_RATIO = 0.6
M4B_MAX_RECORDED_SILENCE_RATIO = 0.06
