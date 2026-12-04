"""L1：旁听用例“对方语音”播放设备的选择规则（纯函数，无设备、无授权）。

规则来源：已核销的 e2e-peer-output/01（原记录见 git 历史）。tap 的聚合设备主设备是当前
系统默认输出（`crates/platform-macos/src/coreaudio.rs` 的 `default_output_device()`），所以把默认输出
切到耳机后，M1/M2 的“对方说话”也必须播到该设备，否则录不到（假失败）或外放（吵到用户）。
"""

from __future__ import annotations

from ptt_e2e.audio_io import NO_PEER_OUTPUT_SKIP, PEER_OUT_ENV, PeerOutput, choose_peer_output


def dev(name: str, outs: int = 2, ins: int = 0) -> dict[str, int | str]:
    return {"name": name, "max_output_channels": outs, "max_input_channels": ins}


def test_override_wins_and_takes_first_substring_match():
    devices = [dev("BlackHole 2ch"), dev("MacBook Pro Speakers"), dev("External Headphones"),
               dev("USB Headset A"), dev("USB Headset B")]
    # 覆盖名优先于默认输出（默认输出是 Speakers）
    got = choose_peer_output(devices, 1, "Headphones")
    assert got == PeerOutput(2, "External Headphones", PEER_OUT_ENV)
    # 子串命中多个时取枚举顺序第一个
    got = choose_peer_output(devices, 1, "USB Headset")
    assert got == PeerOutput(3, "USB Headset A", PEER_OUT_ENV)


def test_default_output_beats_speakers():
    devices = [dev("MacBook Pro Speakers"), dev("External Headphones")]
    got = choose_peer_output(devices, 1, None)
    assert got == PeerOutput(1, "External Headphones", "默认输出")
    # 默认输出本来就是扬声器时维持旧行为（未设置覆盖名不改变选择）
    got = choose_peer_output(devices, 0, None)
    assert got == PeerOutput(0, "MacBook Pro Speakers", "默认输出")


def test_blackhole_is_never_selected_and_blackhole_default_falls_back():
    devices = [dev("BlackHole 2ch"), dev("MacBook Pro Speakers"), dev("External Headphones")]
    # 覆盖名指向 BlackHole：忽略覆盖、跳过 BlackHole 默认输出，回退优先 Speakers
    got = choose_peer_output(devices, 0, "BlackHole")
    assert got is not None
    assert got.index == 1 and got.name == "MacBook Pro Speakers" and got.source == "回退"
    assert any("默认输出是 BlackHole" in n for n in got.notes), got.notes
    assert any(PEER_OUT_ENV in n and "未匹配" in n for n in got.notes), got.notes


def test_invalid_default_index_falls_back_to_speakers():
    devices = [dev("External Headphones"), dev("MacBook Pro Speakers")]
    for idx in (None, -1, 99):
        got = choose_peer_output(devices, idx, None)
        assert got == PeerOutput(1, "MacBook Pro Speakers", "回退")


def test_unmatched_override_falls_through_to_default_output():
    devices = [dev("MacBook Pro Speakers"), dev("External Headphones")]
    got = choose_peer_output(devices, 1, "No Such Device")
    assert got is not None
    assert (got.index, got.name, got.source) == (1, "External Headphones", "默认输出")
    assert any(PEER_OUT_ENV in n and "未匹配" in n for n in got.notes), got.notes


def test_no_usable_output_returns_none_and_skip_copy_is_stable():
    devices = [dev("BlackHole 2ch"), dev("BlackHole 16ch", outs=16),
               dev("MacBook Pro Microphone", outs=0)]
    assert choose_peer_output(devices, 0, None) is None
    assert choose_peer_output(devices, 0, "BlackHole") is None
    assert choose_peer_output([], None, None) is None
    # 调用方 SKIP 文案保持既有风格（无可用非 BlackHole 输出设备）
    assert NO_PEER_OUTPUT_SKIP == "没有可用的非 BlackHole 输出设备（对方语音无处播放；检查系统输出设备）"
