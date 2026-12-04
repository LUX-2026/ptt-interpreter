"""虚拟设备音频 IO：设备查找、从指定输入设备录回、向指定输出设备播放、wav 读写。

只向/从“指定设备”播放/录制，不改系统默认输入输出与音量。sounddevice 只在真正用到时才导入（L1 不依赖它）。
"""

from __future__ import annotations

import threading
import time
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import NamedTuple

import numpy as np
import soundfile as sf

from .metrics import to_mono


def read_wav(path: Path | str) -> tuple[np.ndarray, int]:
    x, sr = sf.read(str(path), dtype="float32", always_2d=False)
    return x, int(sr)


def write_wav(path: Path | str, samples: np.ndarray, rate: int) -> None:
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    sf.write(str(path), samples, rate, subtype="PCM_16")


def resample(x: np.ndarray, src: int, dst: int) -> np.ndarray:
    """线性重采样（仅供转写前处理/对拍；度量本身在原采样率上做，不经它）。"""
    x = to_mono(x)
    if src == dst or len(x) == 0:
        return x
    n = int(round(len(x) * dst / src))
    return np.interp(np.linspace(0, len(x) - 1, n), np.arange(len(x)), x).astype(np.float32)


def find_device(name_part: str, *, kind: str) -> int | None:
    """按名字子串找设备序号；kind = input | output。"""
    import sounddevice as sd
    key = "max_input_channels" if kind == "input" else "max_output_channels"
    for i, d in enumerate(sd.query_devices()):
        if name_part in d["name"] and d[key] > 0:
            return i
    return None


def device_signature() -> list[tuple[str, str]] | None:
    """当前音频设备集合（名称 + 方向），用于 L3 运行中的插拔/切换检测（N-1138）。

    每个设备按可用方向各记一条 `(name, "input"|"output")`，排序后比较；不含序号（CoreAudio 序号会随
    插拔重排，序号变化不代表设备集合变化）。sounddevice 不可用/枚举失败返回 None——调用方据此跳过检查，
    把“缺设备/缺依赖”留给既有的 `l3_env` SKIP，不改变原有行为。
    """
    try:
        import sounddevice as sd

        devices = sd.query_devices()
    except Exception:  # noqa: BLE001 - 枚举不可用不是本检查要判的错
        return None
    sig: list[tuple[str, str]] = []
    for d in devices:
        name = str(d.get("name", ""))
        if int(d.get("max_input_channels", 0)) > 0:
            sig.append((name, "input"))
        if int(d.get("max_output_channels", 0)) > 0:
            sig.append((name, "output"))
    return sorted(sig)


def device_set_diff(baseline: list[tuple[str, str]], current: list[tuple[str, str]]) -> tuple[list, list]:
    """设备集合差异：`(新增, 移除)`；用于报告与失败信息（纯函数，L1 可测）。"""
    added = [d for d in current if d not in baseline]
    removed = [d for d in baseline if d not in current]
    return added, removed


# 测试侧环境变量（不是 app 钩子，不进 spec/ipc）：按设备名子串指定“对方语音”输出。
PEER_OUT_ENV = "PTT_E2E_PEER_OUT"
# 无可用输出时的 SKIP 文案（调用方 `_peer_output` 使用；L1 锁定这份既有文案）。
NO_PEER_OUTPUT_SKIP = "没有可用的非 BlackHole 输出设备（对方语音无处播放；检查系统输出设备）"


class PeerOutput(NamedTuple):
    """`choose_peer_output` 的选择结果（纯数据，索引即“选中设备”）。"""

    index: int
    name: str
    source: str  # PTT_E2E_PEER_OUT / 默认输出 / 回退
    notes: tuple[str, ...] = ()  # 被跳过的更高优先级规则说明（写进 case.notes）


def _usable_outputs(devices: Sequence[Mapping[str, object]]) -> list[tuple[int, str]]:
    """可作“对方语音”输出的设备：有输出通道且名字不含 BlackHole（虚拟回环一律排除）。"""
    usable: list[tuple[int, str]] = []
    for i, d in enumerate(devices):
        name = str(d.get("name", ""))
        if int(d.get("max_output_channels", 0) or 0) > 0 and "BlackHole" not in name:
            usable.append((i, name))
    return usable


def choose_peer_output(
    devices: Sequence[Mapping[str, object]],
    default_output_index: int | None,
    override: str | None,
) -> PeerOutput | None:
    """选“对方说话”的播放设备（纯函数：不 import sounddevice、不改系统设置）。

    优先级：`PTT_E2E_PEER_OUT` 设备名子串（命中多个取枚举顺序第一个）→ 系统默认输出
    （排除 BlackHole）→ 旧回退（任意非 BlackHole 输出，优先名字含 `Speakers`）。
    BlackHole 是虚拟回环，一律不作为出音口；默认输出本身是 BlackHole 时跳过该规则并在
    `notes` 说明。返回 None 表示没有可用输出（调用方 SKIP）。
    """
    usable = _usable_outputs(devices)
    notes: list[str] = []
    key = (override or "").strip()
    if key:
        for i, name in usable:
            if key in name:
                return PeerOutput(i, name, PEER_OUT_ENV)
        notes.append(f"{PEER_OUT_ENV}={key!r} 未匹配到非 BlackHole 输出，已忽略")
    if default_output_index is not None and 0 <= default_output_index < len(devices):
        default_name = str(devices[default_output_index].get("name", ""))
        if "BlackHole" in default_name:
            notes.append(f"默认输出是 BlackHole（{default_name}），已跳过该规则")
        else:
            for i, name in usable:
                if i == default_output_index:
                    return PeerOutput(i, name, "默认输出", tuple(notes))
    for i, name in usable:
        if "Speakers" in name:
            return PeerOutput(i, name, "回退", tuple(notes))
    if usable:
        i, name = usable[0]
        return PeerOutput(i, name, "回退", tuple(notes))
    return None


def default_output_index() -> int | None:
    """sounddevice 当前默认输出设备序号；没有默认设备（-1）或不可解析时返回 None。

    只读查询，不切换系统默认输出。L3 的 tap 聚合设备主设备就是它（见
    `crates/platform-macos/src/coreaudio.rs` 的 `default_output_device()`）。
    """
    try:
        import sounddevice as sd

        value = sd.default.device[1]
    except (ImportError, AttributeError, IndexError, TypeError):
        return None
    if value is None:
        return None
    try:
        idx = int(value)
    except (TypeError, ValueError):
        return None
    return idx if idx >= 0 else None


def device_uid(name_part: str) -> str | None:
    """按名字子串查 CoreAudio 设备 UID（`devices.mic_uid` 要用 UID 选设备）；找不到返回 None。

    sounddevice 只给名字，UID 走 CoreAudio 的 `kAudioDevicePropertyDeviceUID`（CFString，用 CFStringGetCString 取出）。
    """
    import ctypes

    ca = ctypes.CDLL("/System/Library/Frameworks/CoreAudio.framework/CoreAudio")
    cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
    cf.CFStringGetCString.restype = ctypes.c_bool

    def fourcc(s: str) -> int:
        return int.from_bytes(s.encode(), "big")

    class Addr(ctypes.Structure):
        _fields_ = [("selector", ctypes.c_uint32), ("scope", ctypes.c_uint32), ("element", ctypes.c_uint32)]

    def prop(obj: int, sel: str) -> str | None:
        a = Addr(fourcc(sel), fourcc("glob"), 0)
        size = ctypes.c_uint32(0)
        if ca.AudioObjectGetPropertyDataSize(ctypes.c_uint32(obj), ctypes.byref(a), 0, None, ctypes.byref(size)):
            return None
        ref = ctypes.c_void_p()
        if ca.AudioObjectGetPropertyData(ctypes.c_uint32(obj), ctypes.byref(a), 0, None,
                                         ctypes.byref(size), ctypes.byref(ref)):
            return None
        buf = ctypes.create_string_buffer(512)
        # kCFStringEncodingUTF8
        return buf.value.decode(errors="ignore") if cf.CFStringGetCString(ref, buf, 512, 0x08000100) else None

    a = Addr(fourcc("dev#"), fourcc("glob"), 0)
    size = ctypes.c_uint32(0)
    if ca.AudioObjectGetPropertyDataSize(ctypes.c_uint32(1), ctypes.byref(a), 0, None, ctypes.byref(size)):
        return None
    ids = (ctypes.c_uint32 * (size.value // 4))()
    if ca.AudioObjectGetPropertyData(ctypes.c_uint32(1), ctypes.byref(a), 0, None, ctypes.byref(size), ids):
        return None
    for dev in ids:
        name = prop(dev, "lnam")
        if name and name_part in name:
            return prop(dev, "uid ")
    return None


@dataclass
class Recording:
    samples: np.ndarray  # 单声道 float32
    rate: int
    t_start_mono: float  # time.monotonic() 起点（用于与事件时钟粗对齐）
    xruns: dict[str, int] = field(default_factory=dict)  # E-14：录音回调报告的丢帧/溢出计数
    priming: int = 0  # priming_output（流刚起时的正常预热，不计入 xrun）

    @property
    def xrun_total(self) -> int:
        return sum(self.xruns.values())

    def save(self, path: Path | str) -> None:
        write_wav(path, self.samples, self.rate)


# 这些 status 表示采集/播放真的丢帧或溢出（录回会被裁短），度量结果不可信。
XRUN_FLAGS = ("input_overflow", "input_underflow", "output_underflow", "output_overflow")


def check_xruns(case, recording: Recording) -> None:  # noqa: ANN001
    """E-14：把回调丢弃的 status 写进报告；出现丢帧就直接 FAIL——否则录回被裁短时度量会给出错误结论。"""
    case.values["rec_xruns"] = dict(recording.xruns)
    if recording.priming:
        case.values["rec_priming"] = recording.priming
    assert recording.xrun_total == 0, (
        f"录音回调报告 xrun（{recording.xruns}）：录回可能被裁短/丢帧，本次音频度量不可信")


class Recorder:
    """后台从指定输入设备持续录制（BlackHole 2ch 的输入端 = 会议接收端听到的声音）。"""

    def __init__(self, device: int, rate: int = 48_000, channels: int = 2):
        self.device, self.rate, self.channels = device, rate, channels
        self._chunks: list[np.ndarray] = []
        self._stream = None
        self._t0 = 0.0
        self._lock = threading.Lock()
        self._xruns: dict[str, int] = {}
        self._priming = 0

    def start(self) -> None:
        import sounddevice as sd

        def cb(indata, frames, t, status):  # noqa: ANN001, ARG001
            with self._lock:
                self._chunks.append(indata.copy())
                if status:  # E-14：不能静默丢弃——丢帧会让录回被裁短
                    for flag in XRUN_FLAGS:
                        if getattr(status, flag, False):
                            self._xruns[flag] = self._xruns.get(flag, 0) + 1
                    if getattr(status, "priming_output", False):
                        self._priming += 1

        self._t0 = time.monotonic()
        self._stream = sd.InputStream(device=self.device, samplerate=self.rate, channels=self.channels, dtype="float32", callback=cb)
        self._stream.start()

    def peek(self) -> np.ndarray:
        """已录到的单声道样本快照（不停止录音）。用于按“有声音→静音”等待一次播放结束，而不是固定 sleep。"""
        with self._lock:
            data = np.concatenate(self._chunks) if self._chunks else np.zeros((0, self.channels), np.float32)
        return to_mono(data)

    def stop(self) -> Recording:
        if self._stream is not None:
            self._stream.stop()
            self._stream.close()
            self._stream = None
        with self._lock:
            xruns, priming = dict(self._xruns), self._priming
        return Recording(self.peek(), self.rate, self._t0, xruns=xruns, priming=priming)

    def __enter__(self) -> "Recorder":
        self.start()
        return self

    def __exit__(self, *exc) -> None:  # noqa: ANN002
        if self._stream is not None:
            self.stop()


def play(samples: np.ndarray, rate: int, device: int, *, blocking: bool = True) -> None:
    """向指定输出设备播放（“对方说话”）。"""
    import sounddevice as sd
    sd.play(samples, rate, device=device)
    if blocking:
        sd.wait()
