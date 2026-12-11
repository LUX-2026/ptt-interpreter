"""阈值加载与判定：阈值只放 thresholds.toml；到期前“只记录不判定”（状态 RECORDED）。

E-07：RECORDED 等同通过，所以它不能被“纯配置”随手造出来：
  - 逐项 `pending = "原因"` 必须同时带 `expires = "YYYY-MM-DD"` 与 `tracking = "N-xxxx"`，缺任一在加载时就报错；
  - `expires` 早于当天 → 该项判 FAIL（即使实测值本身达标），文案写明“已过期，请修好或重新登记”；
  - `pending` 项占（除 `policy`、`perf` 外的）阈值项比例超过 `policy.pending_max_ratio`（缺省 15%）
    → 汇总（`ptt_e2e.aggregate`）判失败并列出条目；
  - 全局标定期 `policy.record_only_until` 生效时必须带 `policy.record_only_tracking`，且不得推到
    当天之后 `MAX_RECORD_ONLY_DAYS` 天以外（到期自动转为按 value 判定）。
"""

from __future__ import annotations

import datetime as _dt
from dataclasses import dataclass
from pathlib import Path

from .paths import THRESHOLDS

PASS, FAIL, RECORDED = "PASS", "FAIL", "RECORDED"

PENDING_MAX_RATIO = 0.15
MAX_RECORD_ONLY_DAYS = 90
# 不参与 pending 占比分母的组：policy 是配置不是判定项；perf.* 按设计只记录（soft），不是待查项。
_NOT_A_THRESHOLD_GROUP = ("policy", "perf")


@dataclass(frozen=True)
class Verdict:
    name: str
    value: float
    threshold: float
    op: str
    status: str
    basis: str
    pending: str = ""  # 非空 = 该项已知有问题、待查（只记录不判定），值是原因/去向；过期时带“已过期”前缀
    soft: bool = False  # True = 信息性判定（性能快照等），不进用例状态；仍列在报告里

    def as_dict(self) -> dict:
        return {"name": self.name, "value": self.value, "threshold": self.threshold, "op": self.op,
                "status": self.status, "basis": self.basis, "pending": self.pending, "soft": self.soft}


class Thresholds:
    def __init__(self, data: dict, today: _dt.date | None = None):
        self._d = data
        self._today = today or _dt.date.today()
        policy = data.get("policy")
        if not isinstance(policy, dict):
            raise ValueError("thresholds 缺少 [policy] 段（至少要 record_only_until）")
        self.record_only_until = self._parse_date(policy, "record_only_until", where="policy")
        if self.record_only_until > self._today + _dt.timedelta(days=MAX_RECORD_ONLY_DAYS):
            raise ValueError(
                f"policy.record_only_until = {self.record_only_until.isoformat()} 距今天超过 {MAX_RECORD_ONLY_DAYS} 天："
                "标定期不能无限延长，请改回近期日期（到期自动转为按 value 判定）"
            )
        if self.record_only and not str(policy.get("record_only_tracking", "")).strip():
            raise ValueError(
                "标定期生效（record_only_until 在今天之后）时必须提供 policy.record_only_tracking = \"N-xxxx\"，"
                "否则等于凭配置让全部判定项停在 RECORDED"
            )
        ratio = policy.get("pending_max_ratio", PENDING_MAX_RATIO)
        try:
            self.pending_max_ratio = float(ratio)
        except (TypeError, ValueError) as e:
            raise ValueError(f"policy.pending_max_ratio 不是数字：{ratio!r}") from e
        if not 0.0 <= self.pending_max_ratio <= 1.0:
            raise ValueError(f"policy.pending_max_ratio 必须在 [0, 1]：{self.pending_max_ratio}")
        self._pending_items, self._item_count = self._scan_pending()

    @staticmethod
    def _parse_date(cfg: dict, key: str, *, where: str) -> _dt.date:
        raw = cfg.get(key)
        if raw is None or not str(raw).strip():
            raise ValueError(f"{where} 缺少 {key} = \"YYYY-MM-DD\"")
        try:
            return _dt.date.fromisoformat(str(raw))
        except ValueError as e:
            raise ValueError(f"{where}.{key} 不是合法日期（{raw!r}）：要 YYYY-MM-DD") from e

    def _scan_pending(self) -> tuple[list[str], int]:
        """加载时校验每条 `pending` 的登记信息；返回 (pending 条目名, 参与占比的阈值项总数)。"""
        items: list[str] = []
        total = 0
        for group, entries in self._d.items():
            if group in _NOT_A_THRESHOLD_GROUP or not isinstance(entries, dict):
                continue
            for key, cfg in entries.items():
                if not isinstance(cfg, dict):
                    continue
                total += 1
                name = f"{group}.{key}"
                if not str(cfg.get("pending", "")).strip():
                    continue
                missing = [k for k in ("expires", "tracking") if not str(cfg.get(k, "")).strip()]
                if missing:
                    raise ValueError(
                        f"阈值 {name} 标了 pending，但缺少 {'/'.join(missing)}："
                        "pending 必须同时带 expires = \"YYYY-MM-DD\" 与 tracking = \"N-xxxx\"（不能只靠改配置变绿）"
                    )
                self._parse_date(cfg, "expires", where=name)
                items.append(name)
        return items, total

    @classmethod
    def load(cls, path: Path = THRESHOLDS, today: _dt.date | None = None) -> "Thresholds":
        # 延迟导入：`ptt_e2e.gate --l12-only` 要在系统 python3（可能 3.9，没有 tomllib）上也能跑。
        import tomllib
        with open(path, "rb") as f:
            return cls(tomllib.load(f), today)

    @property
    def record_only(self) -> bool:
        return self._today < self.record_only_until

    def pending_report(self) -> dict:
        """pending 占比快照：aggregate 用它决定是否直接判失败。"""
        count, total = len(self._pending_items), self._item_count
        ratio = count / total if total else 0.0
        return {"items": list(self._pending_items), "count": count, "total": total, "ratio": ratio,
                "max_ratio": self.pending_max_ratio, "over_limit": ratio > self.pending_max_ratio}

    def judge(self, name: str, value: float, *, record_only: bool | None = None) -> Verdict:
        """name 形如 `r2.extra_gaps`。缺配置是配置错误，直接抛 KeyError（不静默通过）。

        `record_only=True` 强制本条只记录不判定（性能数据用：只进报告，不让用例失败，也不进用例状态）；
        缺省跟随全局标定期 `policy.record_only_until`。
        配置里带 `pending = "原因"` 的项在到期前只记录（报告里显式标出）；到期后判 FAIL。
        """
        group, key = name.split(".", 1)
        cfg = self._d[group][key]
        thr, op = float(cfg["value"]), str(cfg["op"])
        if op not in ("<=", ">="):
            raise ValueError(f"阈值 {name} 的 op={op!r} 非法（只允许 '<=' / '>='）")
        ok = value <= thr if op == "<=" else value >= thr
        pending = str(cfg.get("pending", ""))
        if pending:
            expires = self._parse_date(cfg, "expires", where=name)
            if self._today > expires:
                # 过期优先于全局标定期：不能让 record_only 把过期待查项继续留在 RECORDED。
                return Verdict(name, float(value), thr, op, FAIL, cfg.get("basis", ""),
                               f"已过期（expires={expires.isoformat()}，tracking={cfg.get('tracking')}）：{pending}；"
                               "请修好或重新登记", soft=record_only is True)
        ro = self.record_only if record_only is None else record_only
        status = RECORDED if (ro or pending) else (PASS if ok else FAIL)
        return Verdict(name, float(value), thr, op, status, cfg.get("basis", ""), pending,
                       soft=record_only is True)
