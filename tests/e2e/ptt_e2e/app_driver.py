"""被测 app 驱动：写隔离的测试配置 → 带钩子环境变量启动 → 经控制文件注入动作 → 读事件 NDJSON → 退出。

被测 app 是 e2e 构建（`.cache/e2e-app/同传箱E2E.app`，独立 identifier `com.local.tongchuanxiang.e2e`），
数据目录 `~/Library/Application Support/com.local.tongchuanxiang.e2e/` 与已装 app 完全隔离；本类**绝不**碰 /Applications。
钩子契约见 spec/ipc/18-e2e-hooks.md。
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import time
from pathlib import Path

from . import paths
from .events import EventLog

DATA_DIR = Path.home() / "Library" / "Application Support" / paths.BUNDLE_ID

# `schema_version` 必须显式给出：`Config::load_str` 先读版本号，缺失即判 Corrupt 并**整体回落推荐配置**
# （speak.mode=off），不会走 schema default 补齐。其余键才由 `Config::from_value` 按 spec/config.schema.json 的 default 补齐。
SCHEMA = json.loads((paths.REPO / "spec" / "config.schema.json").read_text())
SCHEMA_VERSION = int(SCHEMA["properties"]["schema_version"]["const"])

# e2e 状态种子：把 `state.json selftest.last` 标成**今天**已通过，作为自测抑制的**双保险**。
# 主闸门是 H6（`PTT_E2E_NO_SELFTEST=1`）：后端自动触发直接拒绝，且 `get_platform_caps.e2e_no_selftest`
# 让前端跳过首页/会前准备卡的 `if_stale` 自动自测（N-1134）。种子仍保留，覆盖任何遗漏的入口：
# 判据是“今天有没有结果”（`isToday(result.at)`），所以 `at` 必须是当前时间，不能是 0，
# 否则每条 L3 用例都可能并发跑一轮自测：探测麦克风、往虚拟麦写自测音、翻译一句固定 "Hello."
# （会污染 M3-mic 的桩事件选择），并在重负载下抢 CPU/音频时序。
# 形状对齐 `SelfTestResult`（`selftest/mod.rs`）：`SelftestDoneData` 的字段 + `total_ms` + `trigger`。
def _state_seed() -> dict:
    """每次 `start()` 现取当前时间：`at` 必须是“今天”，首页 `if_stale` 才不会自动再测一轮。"""
    return {
        "selftest": {"last": {"run_id": "e2e-seed", "verdict": "ok", "fixes": [], "issues": [],
                              "unverified": [], "at": int(time.time() * 1000), "total_ms": 0,
                              "trigger": "manual"}},
    }

# e2e 配置种子：不含任何 Key；向导标记完成；M3-a = hold + 需确认 + 译音输出；自听关（不出声）；直通关（避免回路）。
M3A_CONFIG = {
    "schema_version": SCHEMA_VERSION,
    "onboarding": {"step": 6, "done": True},
    "speak": {"mode": "hold", "trigger": "hold", "confirm": True, "confirm_timeout_s": None, "output": "voice",
              "passthrough": "off", "self_monitor": False},
    "lang": {"mine": "zh", "peer": "en"},
}


def _speak_config(**speak) -> dict:
    """speak 段的 e2e 种子：向导完成、中→英、不出自听；其余按用例覆盖。"""
    base = {"trigger": "hold", "confirm": True, "confirm_timeout_s": None, "output": "voice",
            "passthrough": "auto", "self_monitor": False}
    base.update(speak)
    return {"schema_version": SCHEMA_VERSION, "onboarding": {"step": 6, "done": True},
            "speak": base, "lang": {"mine": "zh", "peer": "en"}}


# M3-b：模式 A（按住翻译）+ 需确认；直通 on 让麦克风常开——**不按发言键**说英文时原声直通进虚拟麦。
# 用 on 而不是 auto：auto 会按 `tts_out` 设备风险自动暂停（默认输出是内置扬声器 → speaker_output；
# 耳机类才安全），e2e 机器上输出设备任意，只有 on 才稳定走到“直通”这条被测路径（spec/audio-pipeline §14）。
M3B_CONFIG = _speak_config(mode="hold", passthrough="on")
# M5：不翻译（默认直通）；有效 trigger 由 `speak.mode=off` 推出 Trigger::Off（无视 speak.trigger）。
# passthrough=on 的理由同上（避免被输出设备风险暂停，测的是直通本身）。
M5_CONFIG = _speak_config(mode="off", passthrough="on")
# M4：模式 B 全自动连续监听；无确认窗（confirm=false、auto_confirm_s=0），中文自动译、英文原样合成。
M4_CONFIG = _speak_config(mode="auto", confirm=False, auto_confirm_s=0)


def exe_path(app: Path = paths.APP_BUNDLE) -> Path:
    import plistlib
    info = plistlib.loads((app / "Contents" / "Info.plist").read_bytes())
    return app / "Contents" / "MacOS" / str(info["CFBundleExecutable"])


# 看门狗超时兜底（N-1138）：记录所有已 Popen 但还没被 `stop()` 收走的被测 app。
# 用例可能挂在 `start()` 的 `e2e_ready` 等待里（`with drv` 还没进入，`__exit__` 不会执行），
# 超时路径必须先杀掉这些进程，否则挂起的 app 会污染后续用例。
_LIVE_APP_PROCS: set[subprocess.Popen] = set()

# H1 里属于自测链路的低频事件。除 S1（手动自测用例）外，L3 用例期间**一条都不该出现**：
# 自动自测会探测麦克风、往虚拟麦写自测音、抢音频时序（N-1134）。断言放在 `AppDriver.__exit__`，
# 所有 L3 用例共用，避免每条用例各写一遍。
SELFTEST_EVENTS = frozenset({"selftest_progress", "selftest_done", "selftest_fix"})


def terminate_live_apps(grace_s: float = 2.0) -> list[int]:
    """尽力终止当前仍存活的被测 app 进程，返回被处理过的 pid（看门狗超时用）。"""
    procs = [p for p in list(_LIVE_APP_PROCS) if p.poll() is None]
    for p in procs:
        try:
            p.send_signal(signal.SIGTERM)
        except OSError:
            pass
    deadline = time.monotonic() + grace_s
    for p in procs:
        try:
            p.wait(timeout=max(0.1, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            try:
                p.kill()
            except OSError:
                pass
    for p in procs:
        _LIVE_APP_PROCS.discard(p)
    return [p.pid for p in procs]


def _log_mark(path: Path) -> tuple[int, int]:
    """`(inode, size)`：本轮 `app.log` 的起始位置；文件不存在记 `(0, 0)`。"""
    try:
        st = path.stat()
    except FileNotFoundError:
        return (0, 0)
    return (st.st_ino, st.st_size)


def _read_appended(path: Path, mark: tuple[int, int]) -> str:
    """读 `mark` 之后追加的文本；文件被轮转（inode 变）或截断（size 变小）时从头读。"""
    try:
        st = path.stat()
    except FileNotFoundError:
        return ""
    ino, off = mark
    if ino != st.st_ino or st.st_size < off:
        off = 0
    with open(path, "rb") as f:
        f.seek(off)
        return f.read().decode(errors="ignore")


def engines_from_fields(fields: list[dict]) -> dict[str, str]:
    """`stage=tts_engine` 的日志字段 → `{语言: 解析后的引擎}`（N-1156）。

    同一语言出现多个引擎（例如中途降级）时按字典序用 `,` 连接，报告里能直接看出“不是单一来源”。
    字段只含 `lang`/`engine`（melo/vctk/kokoro/system），不含识别/翻译文本。
    """
    by_lang: dict[str, list[str]] = {}
    for f in fields:
        if f.get("stage") != "tts_engine":
            continue
        lang, engine = f.get("lang"), f.get("engine")
        if isinstance(lang, str) and lang and isinstance(engine, str) and engine:
            by_lang.setdefault(lang, []).append(engine)
    out: dict[str, str] = {}
    for lang, engines in by_lang.items():
        uniq = sorted(set(engines))
        out[lang] = uniq[0] if len(uniq) == 1 else ",".join(uniq)
    return out


# N-1156：本进程创建过的 driver（强引用），供 conftest 在用例结束时按创建时间取该场景的引擎日志。
# 每个 driver 的 `_log_mark` 只覆盖自己 `start()` 之后追加的 app.log 行，因此不同场景互不污染。
_DRIVERS: list["AppDriver"] = []


def engines_since(t0: float) -> dict[str, str]:
    """取 `t0` 之后创建的所有 driver 解析出的引擎（`{语言: 引擎}`）；同时清掉更早的登记，避免无限增长。"""
    global _DRIVERS
    mine = [d for d in _DRIVERS if d._created >= t0]
    _DRIVERS = mine
    merged: dict[str, list[str]] = {}
    for d in mine:
        for lang, engine in d.engines().items():
            merged.setdefault(lang, []).append(engine)
    return {lang: engines[0] if len(set(engines)) == 1 else ",".join(sorted(set(engines)))
            for lang, engines in merged.items()}


class AppDriver:
    def __init__(self, run_dir: Path, *, config: dict | None = None, mic_wav: str | None = "silence",
                 translate_map: Path | None = None, env: dict[str, str] | None = None,
                 app: Path = paths.APP_BUNDLE, allow_selftest: bool = False):
        self.run_dir, self.app = run_dir, app
        self.config = config if config is not None else M3A_CONFIG
        # H6/N-1134 公共断言：用例期间不得出现 `selftest_*`（只有 S1 手动自测用例显式豁免）。
        self.allow_selftest = allow_selftest
        # `mic_wav=None` = 不装 H3，走真实 CoreAudio 麦克风（M3-mic 用）。
        self.mic_wav, self.translate_map, self.extra_env = mic_wav, translate_map, dict(env or {})
        self.sink = run_dir / "events.ndjson"
        self.ctrl = run_dir / "ctrl.ndjson"
        self.log = EventLog(self.sink)
        self.proc: subprocess.Popen | None = None
        self._next_id = 1
        # 上一次 `start()` 的 app 进程号：同一 driver 重启时，旧进程的 `e2e_ready` 还在缓存里，不能当成就绪。
        self._last_pid: int | None = None
        # 本轮成功的动作回执（app 内单调毫秒）：性能快照据此算“动作 → 事件”的延迟分段。
        self.acks: list[dict] = []
        self.stdout_path = run_dir / "app.stdout.txt"
        # app.log 是**跨轮累加**的（同一 bundle id 一直追加）。启动前记下已写字节数，
        # `log_stats` 只统计本进程之后追加的部分，否则上一轮的行会被算进本轮（曾把 5 条误报成 7 条）。
        # 同时记 inode：日志若被轮转/截断，旧偏移会错位并静默少算（N-1048）。
        self._log_mark: tuple[int, int] = (0, 0)
        # N-1156：登记创建时间，conftest 据此把本场景的 `tts_engine` 日志写进报告。
        self._created = time.time()
        self._started = False
        _DRIVERS.append(self)

    # ---- 生命周期
    def seed_config(self) -> None:
        """写 e2e 专用数据目录下的 config.json 与 state.json（只此一处写入；不碰其它数据）。"""
        DATA_DIR.mkdir(parents=True, exist_ok=True)
        for name, obj in (("config.json", self.config), ("state.json", _state_seed())):
            p = DATA_DIR / name
            tmp = p.with_suffix(".tmp")
            tmp.write_text(json.dumps(obj, ensure_ascii=False, indent=1))
            os.chmod(tmp, 0o600)
            os.replace(tmp, p)

    def start(self, *, ready_timeout: float = 60.0) -> None:
        self.seed_config()
        self.ctrl.write_text("")
        # 同一 driver 重启时清掉上一轮的事件缓存（E-11）；新进程也会截断 H1 文件。
        self.log.reset()
        # 只统计本轮追加的 app.log 行（见 `__init__` 注释）；inode + size 一起记，轮转/截断后从头读。
        log = self.app_log_dir() / "app.log"
        self._log_mark = _log_mark(log)
        self._started = True
        env = dict(os.environ)
        env.update({"PTT_E2E": "1", "PTT_E2E_SINK": str(self.sink), "PTT_E2E_CTRL": str(self.ctrl),
                    "PTT_MODELS_DIR": str(paths.MODELS),
                    # 自动自测（启动/设备变化/唤醒）会探测麦克风并往虚拟麦写自测音，与用例的录回和播放时序抢资源；
                    # 实测同一用例取块等待日志在 0～5 次之间抖动（N-1046 起内部等待记 `tts_internal_wait`）。自测另有独立用例，这里关掉自动触发（手动不受影响）。
                    "PTT_E2E_NO_SELFTEST": "1"})
        if self.mic_wav is not None:
            env["PTT_E2E_MIC_WAV"] = self.mic_wav
        if self.translate_map:
            env["PTT_E2E_TRANSLATE_MAP"] = str(self.translate_map)
        env.update(self.extra_env)  # 用例专用钩子（如 H7 的 PTT_E2E_TTS_OUT）
        out = open(self.stdout_path, "wb")
        self.proc = subprocess.Popen([str(exe_path(self.app))], env=env, stdout=out, stderr=subprocess.STDOUT)
        _LIVE_APP_PROCS.add(self.proc)  # 看门狗超时时据此兜底杀进程（含 start() 中途挂起）
        pid = self.proc.pid
        try:
            ready = self.log.wait_for("e2e_ready", lambda e: e["data"].get("pid") != self._last_pid,
                                      timeout=ready_timeout)
        except BaseException:
            # `start()` 失败时 `with drv` 还没进入，`__exit__` 不会执行；这里先收掉半启动的 app，
            # 否则它会带着单实例锁/设备句柄活到后续用例（N-1138 看门狗兜底之外的常规清理）。
            self.stop()
            raise
        self._last_pid = ready["data"].get("pid", pid)

    @property
    def pid(self) -> int | None:
        """本轮 app 进程号（`start()` 从 `e2e_ready` 记下）。"""
        return self._last_pid

    def wait_listen_ready(self, *, timeout: float = 60.0) -> dict:
        """等旁听链路真正就绪（采集已开、VAD/识别/草稿引擎已装载、分段器已装好）。

        `e2e_ready` 只表示进程/控制通道就绪，此时模型可能仍在装载、采集未必打开；
        不等它就播放，冷启动开头的声音会落空（N-1056）。见 spec/ipc/18-e2e-hooks.md。
        """
        return self.log.wait_for("listen_ready", lambda e: e["data"].get("pid") == self._last_pid,
                                 timeout=timeout)

    def stop(self) -> None:
        if self.proc is None:
            return
        if self.proc.poll() is None:
            self.proc.send_signal(signal.SIGTERM)
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        _LIVE_APP_PROCS.discard(self.proc)
        self.proc = None

    def __enter__(self) -> "AppDriver":
        self.start()
        return self

    def __exit__(self, exc_type=None, exc=None, tb=None) -> None:  # noqa: ANN001
        self.stop()
        # 用例本身已失败时保留原始异常，不再叠加这条断言（避免掩盖真正的红因）。
        if exc_type is None:
            self._assert_no_selftest()

    def _assert_no_selftest(self) -> None:
        """H6/N-1134：用例期间不得出现自测事件（S1 豁免）。

        前端 `if_stale` 自测曾在每条用例里并发跑一轮：探测麦克风、往虚拟麦写自测音、翻译固定句，
        污染桩事件选择并与录回/播放抢时序。这条断言让“闸门失效”直接变红，而不是靠种子掩盖。
        """
        if self.allow_selftest:
            return
        hits = [e["event"] for e in self.log.events if e["event"] in SELFTEST_EVENTS]
        if hits:
            raise AssertionError(
                f"用例期间出现了自测事件 {sorted(set(hits))}（共 {len(hits)} 条）：H6 闸门失效。"
                "检查 PTT_E2E_NO_SELFTEST=1、get_platform_caps.e2e_no_selftest 与前端 if_stale 跳过；"
                "手动自测用例 S1 需 AppDriver(allow_selftest=True)。"
            )

    # ---- H2 动作
    def action(self, kind: str, *, wait_ack: bool = True, timeout: float = 10.0, **extra) -> dict | None:
        i, self._next_id = self._next_id, self._next_id + 1
        with open(self.ctrl, "a") as f:
            f.write(json.dumps({"id": i, "kind": kind, **extra}) + "\n")
        if not wait_ack:
            return None
        ack = self.log.wait_for("e2e_ack", lambda e: e["data"].get("id") == i, timeout=timeout)
        if not ack["data"].get("ok"):
            raise RuntimeError(f"动作 {kind} 被拒绝：{ack['data'].get('error')}")
        self.acks.append({"kind": kind, "t_ms": ack["t_ms"]})
        return ack

    def action_data(self, kind: str, *, timeout: float = 10.0, **extra) -> dict:
        """动作回执里的 `data` 载荷（探测类动作才有；无载荷返回空 dict）。

        `action()` 返回的是整条 H1 事件 `{t_ms,event,data:{id,kind,ok,error,data}}`，探测结果在
        第三层 `data` 里；用例直接取 `ack["data"]` 会拿到信封本身（曾因此把 `window_open` 恒判 False）。
        """
        ack = self.action(kind, timeout=timeout, **extra) or {}
        inner = (ack.get("data") or {}).get("data")
        return dict(inner or {})

    # ---- 诊断留证
    def app_log_dir(self) -> Path:
        return Path.home() / "Library" / "Logs" / paths.BUNDLE_ID

    def _log_fields(self) -> list[dict]:
        """本轮 app.log 里每行的 `fields`（只读 `start()` 之后追加的字节；app.log 跨轮累加）。日志不含识别/翻译文本。"""
        text = _read_appended(self.app_log_dir() / "app.log", self._log_mark)
        out: list[dict] = []
        for line in text.splitlines():
            try:
                f = json.loads(line).get("fields")
            except json.JSONDecodeError:
                continue
            if isinstance(f, dict):
                out.append(f)
        return out

    def app_log_lines(self, substr: str) -> list[str]:
        """本轮 app.log 里含 `substr` 的原始行（只读 `start()` 之后追加的字节；app.log 跨轮累加）。"""
        text = _read_appended(self.app_log_dir() / "app.log", self._log_mark)
        return [line for line in text.splitlines() if substr in line]

    def log_stats(self) -> dict[str, int]:
        """本轮 app.log 里白名单数值字段的计数（不读文本）：如 stage=tts_underrun 的出现次数。"""
        stats: dict[str, int] = {}
        for f in self._log_fields():
            if "stage" in f:
                stats[str(f["stage"])] = stats.get(str(f["stage"]), 0) + 1
        return stats

    def log_latencies(self) -> dict[str, list[float]]:
        """本轮 app.log 的 `latency_*` 打点（stage → ms 列表）。只含数字，用于性能报告。"""
        out: dict[str, list[float]] = {}
        for f in self._log_fields():
            stage, ms = f.get("stage"), f.get("ms")
            if isinstance(stage, str) and stage.startswith("latency_") and isinstance(ms, (int, float)):
                out.setdefault(stage, []).append(float(ms))
        return out

    def log_stage_events(self, stage: str) -> list[dict]:
        """本轮 app.log 里某个 `stage` 打点的原始字段（含 utt 等标识；日志不含识别/翻译文本）。"""
        return [f for f in self._log_fields() if f.get("stage") == stage]

    def engines(self) -> dict[str, str]:
        """本场景实际使用的出声引擎（N-1156）：`{语言: 解析后的引擎 token}`。

        来源是 `stage=tts_engine` 日志（每次合成前一条，已在 app 侧处理 auto 默认与降级），
        未 `start()` 或没有合成时为 `{}`。token 与 `voice.*_engine` 同名：melo/vctk/kokoro/system/none。
        """
        if not self._started:
            return {}
        return engines_from_fields(self._log_fields())
    def wait_idle(self, timeout: float = 60.0) -> None:
        """等发言链路回到空闲：最后一个 pipeline_stage 之后 1 s 无新事件。"""
        end, last = time.monotonic() + timeout, -1
        while time.monotonic() < end:
            n = len(self.log.events)
            if n == last:
                return
            last = n
            time.sleep(1.0)
