"""L3：手动自测链路（N-1047）。

H6 关掉了**自动**自测（它会与 L3 用例抢虚拟麦/播放时序），代价是 L3 曾不覆盖自测。本用例补上：
手动 `selftest_start`（H2）→ H1 收 `selftest_progress`/`selftest_done` → 断言五个阶段都跑过、麦克风探针
能听到 H3 喂的真实语音（不报 `mic_silent`）、结果结构有效，并且自测结束后发言链路仍能正常出确认窗
（自测没把运行时搅坏）。

自测会主动放极轻测试音、写虚拟麦回环；本用例独占运行（`--scenario S1`）。

安静环境还要在自测的 `listen` 阶段向非 BlackHole 输出放一小段极轻的夹具音频（N-1346）：e2e 身份的私有
预检是 Denied，自测的系统音频权限真实探测（`verify_signal`，建 tap 拉流最长 2.5 s）只有收到非零样本才会
翻成 Granted，否则自测误报 `perm_sys`。
"""

from __future__ import annotations

import json
import os
import time

import numpy as np
import pytest

from ptt_e2e import paths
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
from ptt_e2e.events import payload

SRC = "请在明天会议开始之前把报告发给我"
DST = "Ok, I will send it now."
STAGES = {"mic", "out", "listen", "asr_tr", "bench"}
# 权限探测期夹具的峰值（线性）：`verify_signal` 只判「非全零」，压到约 −40 dBFS 足够，又能让紧随其后的
# 自测回环判定（1 kHz、约 −28 dBFS、频带下限 −55 dBFS）不受干扰，见 `_play_for_perm_probe`。
QUIET_PEAK = 0.01


def _peer_output(case) -> int:  # noqa: ANN001
    """夹具播放设备：`PTT_E2E_PEER_OUT` > 系统默认输出 > 回退（均排除 BlackHole 回环）。

    与 M1/M2 的 `_peer_output` 同一条规则（`ptt_e2e.audio_io.choose_peer_output`）；没有可用输出时按
    既有 SKIP 口径写缺项，不把环境缺项判成 S1 失败。
    """
    import sounddevice as sd
    choice = choose_peer_output(sd.query_devices(), default_output_index(), os.environ.get(PEER_OUT_ENV))
    if choice is None:
        pytest.skip(NO_PEER_OUTPUT_SKIP)
    case.notes.append(f"自测期间夹具播放设备：{choice.name}（来源：{choice.source}）")
    case.notes.extend(choice.notes)
    return choice.index


def _listen_stage_running(e: dict, run_id: str) -> bool:
    """`selftest_progress` 是否为本轮 `listen` 阶段的 `running`（先于权限真实探测发出）。"""
    p = payload(e)
    return p.get("run_id") == run_id and p.get("stage") == "listen" and p.get("state") == "running"


def _play_for_perm_probe(case, x, sr: int, dev: int) -> None:  # noqa: ANN001
    """向 `dev` 播极轻的夹具音频，覆盖自测 `listen` 阶段的权限真实探测拉流窗口（N-1346）。

    音量压到 `QUIET_PEAK`：`verify_signal` 只要求非零样本；正常音量会让 pre 基线/频谱被夹具占据，
    把自测紧接着放的回环测试音判成 `ToneNotHeard`（→ `need_restart_app`）。播不出来 = 环境缺项，SKIP。
    """
    peak = float(np.max(np.abs(x))) if x.size else 0.0
    try:
        play(resample(x * (QUIET_PEAK / peak) if peak > 0 else x, sr, 48_000), 48_000, dev)
    except Exception as e:  # noqa: BLE001 - 设备/驱动问题不是用例结论，按 L3 既有 SKIP 口径处理
        case.skip_reasons = [f"夹具音频播放失败（输出设备不可用？）：{e}"]
        pytest.skip(f"夹具音频播放失败，无法让权限探测收到非零样本：{e}")


def _config(**speak) -> dict:
    # `speak.mode` 必填：缺省 schema 会落到 `off`（= 不翻译、按键无动作），发言链路整条不会启动。
    base = {"mode": "hold", "trigger": "hold", "confirm": True, "confirm_timeout_s": None,
            "output": "voice", "passthrough": "off", "self_monitor": False}
    base.update(speak)
    return {"schema_version": SCHEMA_VERSION, "onboarding": {"step": 6, "done": True},
            "speak": base, "lang": {"mine": "zh", "peer": "en"}}


def _map_file(run_dir):
    p = run_dir / "translate-map-selftest.json"
    p.write_text(json.dumps({"map": {SRC: DST}, "default": DST}, ensure_ascii=False))
    return p


@pytest.mark.l3
@pytest.mark.scenario("S1")
def test_s1_manual_selftest_completes_and_leaves_speak_chain_healthy(case, l3_env, run_dir):
    """S1 手动自测：五阶段跑完、麦克风探针听到 H3 语音（非 mic_silent）、结束后发言链路仍可用"""
    d = run_dir / "s1"
    d.mkdir(parents=True, exist_ok=True)
    wav = paths.GOLDEN / "m3a_zh_request.wav"
    x, sr = read_wav(wav)
    # 先选播放设备：没有可用的非 BlackHole 输出时按 L3 既有口径 SKIP，不启动 app、不判失败。
    dev = _peer_output(case)
    # 自测的麦克风探针会短暂打开麦克风；H3 把这段真实语音当作“环境声”，才能证明探针链路可用。
    # 本用例**主动**触发自测，豁免 `AppDriver` 的“用例期间无 selftest 事件”公共断言（H6/N-1134）。
    drv = AppDriver(d, config=_config(), mic_wav=str(wav), translate_map=_map_file(run_dir),
                    allow_selftest=True)
    with drv:
        start = drv.action_data("selftest_start", timeout=30)
        case.values["selftest_start"] = {k: start.get(k) for k in ("run_id", "joined", "rejected")}
        assert start.get("rejected") is None, f"自测被闸门拒绝：{start.get('rejected')}"
        assert start.get("run_id"), f"selftest_start 没返回 run_id：{start}"
        run_id = start["run_id"]

        # N-1346：`listen` 阶段的 running 进度先落盘（H1 逐行 flush），`stage_listen` 随后才做权限探测，
        # 所以等到它再播放正好落在 2.5 s 拉流窗口内（安静环境的 `perm_sys` 误报即由此消除）。
        # 播放同步阻塞，结束后再等 `selftest_done`；`wait_for` 扫描已落盘事件，播放期间到达的事件不会丢。
        drv.log.wait_for("selftest_progress", lambda e: _listen_stage_running(e, run_id), timeout=120)
        _play_for_perm_probe(case, x, sr, dev)
        case.values["perm_probe_playback"] = True

        done = drv.log.wait_for("selftest_done", lambda e: payload(e).get("run_id") == run_id, timeout=240)
        result = payload(done)
    progress = [payload(e) for e in drv.log.events
                if e["event"] == "selftest_progress" and payload(e).get("run_id") == run_id]
    stages = {p.get("stage") for p in progress}
    issues = [i.get("id") for i in result.get("issues", [])]
    case.values["progress_stages"] = sorted(s for s in stages if s)
    case.values["verdict"] = result.get("verdict")
    case.values["issues"] = issues
    case.values["unverified"] = result.get("unverified")
    case.values["partial"] = result.get("partial")
    case.evidence["events"] = "s1/events.ndjson"

    # E-03：`ok` 才算通过；`step`（用户中途停下/未走完）只在不带任何 issue 时可接受；
    # `fail` 是明确失败，不得因为“verdict 合法”就放过。
    verdict = result.get("verdict")
    assert verdict in ("ok", "step", "fail"), f"verdict 非法：{verdict}"
    assert verdict != "fail", f"自测结论是 fail（issues={issues}）"
    if verdict == "step":
        assert not issues, f"自测只走到 step 且带着 issue：{issues}"
    assert STAGES <= stages, f"自测阶段不全：跑到 {sorted(stages)}，缺 {sorted(STAGES - stages)}"
    # H3 喂的是真实语音：麦克风探针必须听到东西，不能报“无声”。
    assert "mic_silent" not in issues, f"麦克风探针没听到 H3 的 wav（issues={issues}）"

    # 自测结束后发言链路仍可用：按住 → 喂 wav → 松开 → 出确认窗（不发送，避免多余出声）。
    with drv:
        drv.action("hold_down")
        drv.action("mic_feed", path=str(wav))
        time.sleep(len(x) / sr + 0.4)
        drv.action("hold_up")
        req = drv.log.wait_for("confirm_request", timeout=45)
        case.values["speak_chain_after_selftest"] = payload(req).get("translated") == DST
        drv.action("discard")
    assert payload(req).get("translated") == DST, "自测结束后发言链路拿不到确认请求（H4/识别链被搅坏）"
    case.notes.append("自测是主动探测（放测试音 + 短开麦克风），报告只记录 verdict/issues，不把环境缺项当用例失败。")
