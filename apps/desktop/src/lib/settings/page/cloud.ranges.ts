// 云端实时组·高级数值的合法区间（票 81 / 批 D）：数据来自 `../ranges.generated.json`，
// 由 `scripts/gen-settings-ranges.py` 从 `spec/config.schema.json` 生成、`check-contracts.sh` 校验一致。
// 组件不手抄数字；`cloud.ranges.test.ts` 另读 schema 断言来源。
// 批 D 裁决：idle_ms / max_reconnects 已从 schema 撤回（无读取点、重连阶梯是固定常量），只留 keepalive。
import ranges from '../ranges.generated.json';

export interface NumRange {
  minimum: number;
  maximum: number;
}

export const CLOUD_RANGES = {
  keepalive: ranges.link.cloud.keepalive_ms,
} as const satisfies Record<string, NumRange>;
