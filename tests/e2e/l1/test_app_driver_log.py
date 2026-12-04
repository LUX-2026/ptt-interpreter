"""AppDriver 的 app.log 增量读取（N-1048）：只读本轮追加；轮转/截断后从头读，不静默少算。"""

from __future__ import annotations

import json

from ptt_e2e import report
from ptt_e2e.app_driver import _log_mark, _read_appended, engines_from_fields
from ptt_e2e.events import EventLog


def _line(name: str, t_ms: int) -> str:
    return json.dumps({"t_ms": t_ms, "event": name, "data": {}}) + "\n"


def test_event_log_reads_after_restart_truncation(tmp_path):
    """被测 app 重启会重建事件文件；旧偏移大于新文件时必须回到文件头（否则新进程事件全看不到）。"""
    p = tmp_path / "events.ndjson"
    p.write_text(_line("e2e_ready", 1) + _line("old", 2))
    log = EventLog(p)
    assert [e["event"] for e in log.poll()] == ["e2e_ready", "old"]
    p.write_text(_line("e2e_ready", 1))  # 新进程启动：截断重写
    assert [e["event"] for e in log.poll()] == ["e2e_ready"]


def test_event_log_drops_stale_events_when_file_is_truncated(tmp_path):
    """E-11：回到文件头时旧进程的事件缓存必须清掉，否则新旧事件混在一起，`find/wait_for` 会命中上一轮。"""
    p = tmp_path / "events.ndjson"
    p.write_text(_line("e2e_ready", 1) + _line("old", 2))
    log = EventLog(p)
    log.poll()
    p.write_text(_line("e2e_ready", 1))  # 新进程
    log.poll()
    assert [e["event"] for e in log.events] == ["e2e_ready"]
    assert log.find("old") is None


def test_event_log_reset_clears_cache(tmp_path):
    p = tmp_path / "events.ndjson"
    p.write_text(_line("a", 1))
    log = EventLog(p)
    assert log.count("a") == 1
    log.reset()
    assert log._events == [] and log._pos == 0  # 缓存清空、偏移回零
    assert [e["event"] for e in log.poll()] == ["a"]  # 重置后从头读当前文件


def test_reads_only_bytes_appended_after_the_mark(tmp_path):
    p = tmp_path / "app.log"
    p.write_text("上一轮\n")
    mark = _log_mark(p)
    with open(p, "a") as f:
        f.write("本轮\n")
    assert _read_appended(p, mark) == "本轮\n"


def test_rotated_file_is_read_from_the_start(tmp_path):
    p = tmp_path / "app.log"
    p.write_text("上一轮\n")
    mark = _log_mark(p)
    q = tmp_path / "app.log.1"
    p.rename(q)  # 轮转：旧文件挪走、同名文件新建（inode 变）
    p.write_text("轮转后的新内容\n")
    assert _read_appended(p, mark) == "轮转后的新内容\n"


def test_truncated_file_is_read_from_the_start(tmp_path):
    p = tmp_path / "app.log"
    p.write_text("x" * 100)
    mark = _log_mark(p)
    p.write_text("短\n")  # 截断：size 变小
    assert _read_appended(p, mark) == "短\n"


def test_missing_file_has_no_lines(tmp_path):
    assert _log_mark(tmp_path / "nope.log") == (0, 0)
    assert _read_appended(tmp_path / "nope.log", (0, 0)) == ""


def test_engines_from_fields_reads_resolved_slots_and_defaults():
    """N-1156：默认槽（zh=melo / en=vctk）也要显式读出，不能因为“没变”就留空。"""
    fields = [
        {"stage": "tts_engine", "lang": "zh", "engine": "melo"},
        {"stage": "tts_engine", "lang": "en", "engine": "vctk"},
        {"stage": "tts_engine", "lang": "zh", "engine": "melo"},
        {"stage": "tts_underrun", "lang": "en", "engine": "vctk"},  # 非本阶段：忽略
    ]
    assert engines_from_fields(fields) == {"zh": "melo", "en": "vctk"}


def test_engines_from_fields_marks_mid_scene_switch():
    """同一语言出现两个引擎（中途降级）时明确写出来，不静默取一个。"""
    fields = [
        {"stage": "tts_engine", "lang": "zh", "engine": "melo"},
        {"stage": "tts_engine", "lang": "zh", "engine": "system"},
    ]
    assert engines_from_fields(fields) == {"zh": "melo,system"}


def test_report_renders_engine_as_engine_not_number():
    c = report.CaseResult("M2-a", "l3")
    c.values["tts.engine.zh"] = "melo"
    md = report.to_markdown(report.build([c], level="l3", started_at=0))
    assert "- 出声引擎 `tts.engine.zh`：melo" in md
    assert "数值 `tts.engine.zh`" not in md
