"""e2e L4 · C3 本地 ASR + 真实文本 LLM（本机 magpie，OpenAI 兼容）：夹具音频 → 英文字幕。

真实外联仅限**回环** magpie（`http://127.0.0.1:3425/v1/`，OpenAI 兼容）；可能消耗 OpenCode Go 额度。
默认关闭，直接 pytest 也需 `PTT_E2E_CLOUD=1`。agent 不执行本用例。只用合成音频与固定文本。
"""

from __future__ import annotations

import time

import pytest

from ptt_e2e import l4, l4_support
from ptt_e2e.app_driver import AppDriver
from ptt_e2e.events import payload


@pytest.mark.l4
@pytest.mark.scenario("C3")
def test_c3_local_llm_magpie(case, thresholds, run_dir):
    """C3 本地旁听 + magpie：中文夹具 → 本地 ASR → 真实文本 LLM → 英文字幕；断言非桩/非系统翻译、usage、无回退。"""
    l4_support.require_l4(case, needs=("l4:c3",), probe=True, need_models=True)
    dev = l4_support.peer_output(case)
    d = run_dir / "c3"
    d.mkdir(parents=True, exist_ok=True)
    drv = AppDriver(d, config=l4_support.c3_config())
    t0_ms = l4_support.wall_ms()
    with drv:
        state = l4_support.app_permission(drv, "system_audio")
        case.notes.append(
            f"被测 app system_audio 预检：{state or 'unknown'}"
            "（e2e 身份可能误报，见 N-1346；不直接据此 SKIP）"
        )
        try:
            drv.wait_listen_ready(timeout=120)
        except TimeoutError as e:
            l4_support.skip_if_external(drv.log, "C3 等不到采集就绪")
            l4_support.skip_if_no_audio(state, "C3 采集未就绪")
            raise AssertionError(str(e)) from e
        time.sleep(l4_support.STARTUP_SETTLE_S)
        t_play = time.monotonic()
        l4_support.play_fixture(dev)
        try:
            subs = l4_support.wait_listen_subs(drv, 1, timeout=120)
        except TimeoutError as e:
            l4_support.skip_if_external(drv.log, "C3 未收到旁听字幕")
            l4_support.skip_if_no_audio(state, "C3 未收到旁听字幕")
            raise AssertionError(str(e)) from e
        l4_support.wait_translations(drv, subs, timeout=60)
        first_subtitle_ms = (time.monotonic() - t_play) * 1000
    usage = l4_support.read_usage_tables(d / "db", t0_ms)

    rows = [r for r in usage["usage"] if r.get("task") == "translate"]
    sub = subs[0]
    raw = payload(sub).get("raw") or ""
    translated = l4_support.translation_of(drv.log, sub)
    if not translated:
        p = payload(sub)
        if p.get("same_lang") or l4_support.looks_like_lang(raw, "en"):
            raise AssertionError("字幕被判为同语言/未翻译（翻译路由方向错误，不是外部失败）")
        if not rows:
            # 有原文、无译文且本轮没有任何 usage 行：magpie 调用未成功（鉴权/额度/连接），
            # 按 spec 记外部原因 SKIP，不把环境问题判成产品 FAIL。
            pytest.skip("magpie 调用未成功（本轮无 usage 行；可能是鉴权/额度/端点不可用），按外部原因记 SKIP")
        raise AssertionError("字幕有原文但无译文（usage 已有后端记录，翻译路由/回填异常）")

    assert raw.strip(), "字幕原文为空"
    assert str(translated).strip(), "字幕译文为空"
    assert l4_support.looks_like_lang(translated, "en"), \
        f"目标语言不是英文（en）：长度 {len(translated)}，字符构成不符合英文"
    engine = payload(sub).get("engine")
    assert engine != "system_mt", "译文来自系统翻译（engine=system_mt），不是真实文本 LLM"
    assert drv.log.find("e2e_stub_translate") is None, "出现 H4 桩翻译事件（C3 不得安装桩）"

    assert rows, "usage 没有本轮 translate 记录（LLM 后端未被调用）"
    backends = sorted({str(r.get("backend")) for r in rows})
    assert backends == ["magpie"], f"翻译后端出现回退/非 magpie：{backends}"
    row = max(rows, key=lambda r: r.get("ts", 0))
    assert (row.get("in_tokens") or 0) > 0, f"usage in_tokens 非正：{row}"
    assert (row.get("out_tokens") or 0) > 0, f"usage out_tokens 非正：{row}"

    case.values["backend"] = backends[0]
    case.values["magpie_model"] = l4.magpie_model()
    case.values["usage_calls"] = len(rows)
    case.values["usage_in_tokens"] = sum(int(r.get("in_tokens") or 0) for r in rows)
    case.values["usage_out_tokens"] = sum(int(r.get("out_tokens") or 0) for r in rows)
    case.values["translated_len"] = len(str(translated))
    case.values["first_subtitle_ms"] = round(first_subtitle_ms, 1)
    case.add(thresholds.judge("c3.subtitle_char_error",
                              l4_support.char_error(l4_support.M3A_DST, translated), record_only=True))
    case.add(thresholds.judge("c3.first_subtitle_ms", round(first_subtitle_ms, 1), record_only=True))
    case.evidence["events"] = "c3/events.ndjson"
    case.notes.append("C3 用本机 magpie（OpenAI 兼容，回环）做真实文本翻译；不恢复 DeepSeek Key，只用固定占位串。")
    case.notes.append("可能消耗 OpenCode Go 额度：只记调用次数/tokens，不估算费用。")
    assert not drv.log.find("e2e_error"), "app 报 e2e_error（看事件文件）"
