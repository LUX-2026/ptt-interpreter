"""AC-03（AC3-a）：说话人标注与定稿解耦——开启区分不拖慢 `subtitle_final`。

L2 用假 diar 延迟 3 s 证明「定稿不等标注」（`e2e_wiring_speaker_labels.rs`）；本用例在真机用同一句
分别在 `perf.diarization=off` / `high` 下跑一遍，比较 app 的「句尾→定稿上屏」打点，判据见
`thresholds.toml` 的 `ac3a.final_extra_ms`。缺设备/构建/授权时由 `l3_env` SKIP。
"""

from __future__ import annotations

import json
import os
import time

import pytest

from ptt_e2e import paths, perf
from ptt_e2e.app_driver import SCHEMA_VERSION, AppDriver
from ptt_e2e.audio_io import (
    NO_PEER_OUTPUT_SKIP,
    PEER_OUT_ENV,
    choose_peer_output,
    default_output_index,
    play,
    read_wav,
    resample,
)

ENTRY = json.loads((paths.SYNTHETIC / "expected.json").read_text())[0]
STUB = "Please send me the report before the meeting starts tomorrow."


def _config(diarization: str) -> dict:
    return {
        "schema_version": SCHEMA_VERSION,
        "onboarding": {"step": 6, "done": True},
        "listen": {"enabled": True, "output": "subtitle"},
        "speak": {"mode": "off", "trigger": "hold", "confirm": True, "confirm_timeout_s": None,
                  "output": "voice", "passthrough": "on", "self_monitor": False},
        "lang": {"mine": "en", "peer": "zh"},
        "subtitle": {"enabled": True},
        "perf": {"diarization": diarization},
    }


def _map_file(run_dir):
    p = run_dir / "translate-map.json"
    p.write_text(json.dumps({"map": {ENTRY["text"]: STUB}, "default": STUB}, ensure_ascii=False), encoding="utf-8")
    return p


def _peer_output(case):  # noqa: ANN001
    import sounddevice as sd
    choice = choose_peer_output(sd.query_devices(), default_output_index(), os.environ.get(PEER_OUT_ENV))
    if choice is None:
        pytest.skip(NO_PEER_OUTPUT_SKIP)
    case.notes.append(f"对方语音播放设备：{choice.name}（来源：{choice.source}）")
    return choice.index


def _run_once(d: "os.PathLike[str]", diarization: str, dev: int) -> float:
    """跑一句，返回 app 打点 `latency_final_shown` 的最后一条（毫秒）。"""
    from pathlib import Path
    d = Path(d)
    d.mkdir(parents=True, exist_ok=True)
    drv = AppDriver(d, config=_config(diarization), translate_map=_map_file(d))
    with drv:
        drv.wait_listen_ready()
        time.sleep(0.5)
        x, sr = read_wav(paths.SYNTHETIC / ENTRY["file"])
        play(resample(x, sr, 48_000), 48_000, dev)
        end = time.monotonic() + 90.0
        while time.monotonic() < end:
            if any(e["event"] == "subtitle_final" for e in drv.log.events):
                break
            time.sleep(0.1)
        else:
            raise AssertionError(
                "90s 内没有旁听定稿。最常见原因：e2e app 没有「屏幕与系统音频录制」授权，或播放设备静音。"
            )
        time.sleep(0.5)  # 等打点落盘
        lat = drv.log_latencies().get("latency_final_shown", [])
    assert lat, "app 没有写出 latency_final_shown（`PTT_E2E=1` 打点缺失）"
    return float(lat[-1])


@pytest.mark.l3
@pytest.mark.scenario("AC3-a")
def test_ac3a_diar_does_not_delay_final(case, thresholds, l3_env, run_dir):
    """AC3-a 开启说话人区分后句尾→定稿延迟不比关闭多（真机 off/high 成对比较）"""
    dev = _peer_output(case)
    off = _run_once(run_dir / "ac3a-off", "off", dev)
    on = _run_once(run_dir / "ac3a-on", "high", dev)
    extra = max(0.0, on - off)
    case.values["final_latency_off_ms"] = off
    case.values["final_latency_on_ms"] = on
    case.values["final_extra_ms"] = extra
    case.add(thresholds.judge("ac3a.final_extra_ms", extra))
    case.notes.append(
        f"off={off:.0f}ms high={on:.0f}ms extra={extra:.0f}ms；"
        "同机型首次基线未采集，判据暂取 L2 假 diar 的 500ms 余量。"
    )
    perf.record(case, thresholds, {})
