"""L1：E-07 —— `pending` / `record_only_until` 不能只靠改配置把门禁变绿。

- `pending` 必须同时带 `expires` 与 `tracking`，缺任一在加载阈值时就报错；
- 到期日早于当天 → 该项判 FAIL（即使实测值本身达标）；
- `pending` 项占（非 perf）阈值项的比例超过上限 → 汇总（aggregate）直接失败并列条目；
- 全局标定期 `record_only_until` 同样受期限约束（生效时必须带跟踪号，且不能推到 90 天之外）。
"""

from __future__ import annotations

import datetime as dt

import pytest

from ptt_e2e import aggregate, report
from ptt_e2e.thresholds import FAIL, RECORDED, Thresholds

TODAY = dt.date(2026, 12, 1)


def _pending(**extra) -> dict:
    cfg = {"value": 1.0, "op": "<=", "basis": "测试", "pending": "已知问题"}
    cfg.update(extra)
    return cfg


def _data(items: dict, **policy) -> dict:
    p = {"record_only_until": "2026-01-01"}  # 缺省已过期 = 按 value 强制判定
    p.update(policy)
    return {"policy": p, **items}


def _ratio_data(n_pending: int, total: int) -> dict:
    """total 个普通项，其中前 n_pending 个按新格式登记为 pending。"""
    items = {f"g{i}": {"k": {"value": 1.0, "op": "<=", "basis": "测试"}} for i in range(total)}
    for i in range(n_pending):
        items[f"g{i}"]["k"].update(_pending(expires="2027-06-01", tracking="N-1234"))
    return _data(items)


def test_pending_without_expires_is_a_load_error():
    data = _data({"x": {"y": _pending(tracking="N-1234")}})
    with pytest.raises(ValueError, match="expires"):
        Thresholds(data, today=TODAY)


def test_pending_without_tracking_is_a_load_error():
    data = _data({"x": {"y": _pending(expires="2027-06-01")}})
    with pytest.raises(ValueError, match="tracking"):
        Thresholds(data, today=TODAY)


def test_registered_pending_is_recorded_until_expiry():
    data = _data({"x": {"y": _pending(expires="2027-06-01", tracking="N-1234")}})
    v = Thresholds(data, today=TODAY).judge("x.y", 999)
    assert v.status == RECORDED and "已知问题" in v.pending


def test_expired_pending_fails_even_when_the_value_passes():
    data = _data({"x": {"y": _pending(expires="2026-11-30", tracking="N-1234")}})
    v = Thresholds(data, today=TODAY).judge("x.y", 0.0)  # 实测值达标也不放过：到期就是 FAIL
    assert v.status == FAIL
    assert "过期" in v.pending and "2026-11-30" in v.pending
    c = report.CaseResult("C", "l3")
    c.add(v)
    c.finalize()
    assert c.status == FAIL


def test_expired_pending_fails_inside_a_record_only_window(tmp_path):
    """标定期内也不能靠全局 record_only 掩盖过期的 pending。"""
    data = _data({"x": {"y": _pending(expires="2026-11-30", tracking="N-1234")}},
                 record_only_until="2026-12-11", record_only_tracking="N-1234")
    t = Thresholds(data, today=TODAY)
    assert t.record_only
    assert t.judge("x.y", 0.0).status == FAIL


def test_pending_ratio_over_limit_fails_aggregate_and_lists_items(tmp_path):
    t = Thresholds(_ratio_data(2, 4), today=TODAY)  # 50% > 15%
    with pytest.raises(ValueError) as ei:
        aggregate.aggregate(tmp_path, None, "all", thresholds=t)
    msg = str(ei.value)
    assert "pending" in msg and "50%" in msg
    assert "g0.k" in msg and "g1.k" in msg, "失败的汇总必须列出具体条目"


def test_pending_ratio_under_limit_passes_aggregate(tmp_path):
    t = Thresholds(_ratio_data(1, 10), today=TODAY)  # 10% <= 15%
    rep = aggregate.aggregate(tmp_path, None, "all", thresholds=t)
    assert rep["summary"]["pass"] == 0


def test_record_only_window_requires_tracking():
    data = _data({}, record_only_until="2026-12-11")  # 10 天后，仍在标定期
    with pytest.raises(ValueError, match="tracking"):
        Thresholds(data, today=TODAY)
    data = _data({"x": {"y": {"value": 1.0, "op": "<=", "basis": "测试"}}},
                 record_only_until="2026-12-11", record_only_tracking="N-1234")
    t = Thresholds(data, today=TODAY)
    assert t.record_only and t.judge("x.y", 999).status == RECORDED


def test_record_only_window_cannot_be_pushed_beyond_the_horizon():
    data = _data({}, record_only_until="2027-06-01", record_only_tracking="N-1234")
    with pytest.raises(ValueError, match="90"):
        Thresholds(data, today=TODAY)


def test_real_thresholds_load_with_the_new_pending_contract():
    """真实 thresholds.toml 也必须合规（缺 expires/tracking 会在这里红）。"""
    t = Thresholds.load(today=TODAY)
    pr = t.pending_report()
    assert pr["count"] <= pr["max_ratio"] * pr["total"], f"pending 占比超限：{pr}"
