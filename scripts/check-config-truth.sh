#!/usr/bin/env bash
# 配置真值静态门禁（票 12，P-90…P-95）：
#   ① settings / home / panel / wizard 的写入点与 SettingRow path 必须指向 spec/config.schema.json 里存在的键；
#   ② 同一配置键跨文件多个写入实现 → 必须登记在 scripts/config-truth-allowlist.txt（共享 helper/唯一实现说明）；
#   ③ 生效时机词：NEXT_START_KEYS 的键不得写「下一句生效/立即生效」，热生效键不得写「重开应用后生效」；
#      同一键出现两个时机即红；文案里出现「重开应用」而对象是服务商/凭据/方式/方案也红（P-95 的历史形态）；
#      SESSION_TUNE_KEYS（`listen/draft.rs`，perf.asr_share / perf.idle_unload_min）只在会话开始快照，
#      必须 `applies="session"`；其它键不得冒充 session（P1-4「下一场会议生效」）；
#   ④ 禁止 `lang.peer='auto'` 的第二表示（自动识别只写 `lang.per_sentence=true`）；
#   ⑤ 设计文档（docs/design）里的时机词与键等级交叉校验：启动期键不得写「下一句/下一场会议/立即」，
#      热生效键不得写「重开应用」，会话级键不得写「立即生效」；同一键出现两种时机即红；
#   ⑥ i18n 时机词：`settings.applies_*` 文案须含对应时机词；SettingRow 描述里的时机词不得与键的
#      时机等级矛盾，也不得与 applies 重复标注（同一行只留一处时机）。
# 用法：bash scripts/check-config-truth.sh [--selftest]
# 退出码：0 通过；1 有违规；2 用法/环境错误。只读，不改文件。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
exec python3 - "$ROOT" "$@" <<'PY'
import json
import pathlib
import re
import sys
import tempfile

ROOT = pathlib.Path(sys.argv[1])
SELFTEST = "--selftest" in sys.argv[2:]
UI_ROOTS = ["apps/desktop/src/lib/settings", "apps/desktop/src/lib/home",
            "apps/desktop/src/lib/panel", "apps/desktop/src/lib/wizard"]
SPEC_DIR = "docs/design"
RUST_SETTINGS = "apps/desktop/src-tauri/src/ipc_settings.rs"
RUST_SESSION = "apps/desktop/src-tauri/src/listen/draft.rs"
SCHEMA = "spec/config.schema.json"
ALLOWLIST = "scripts/config-truth-allowlist.txt"
I18N = "apps/desktop/src/lib/i18n/zh-CN.json"

RESTART_WORDS = ["重开应用后生效", "重开应用才生效", "要重开应用", "需重开应用", "下次启动生效"]
NEGATED_RESTART = ["无需重开应用", "不需重开应用", "不用重开应用", "不重开应用", "不用重开", "无需重启"]
SESSION_WORD = "下一场会议生效"
NEXT_WORDS = ["下一句生效", "下一句起生效", "下一次翻译请求生效", "下次开始生效", SESSION_WORD]
NOW_WORDS = ["保存后立即生效", "立即生效", "即时生效"]
HOT_DOMAIN_WORDS = ["服务商", "凭据", "翻译方式", "方案", "云端模式", "云端音到音"]
# SettingRow `applies` 的 i18n 文案真值：后缀词必须与时机一致（P1-4：session 的文案是「下一场会议生效」）。
APPLIES_I18N = {
    "next": ("settings.applies_next", "下一句生效"),
    "session": ("settings.applies_session", SESSION_WORD),
    "restart": ("settings.applies_restart", "下次启动生效"),
}


def strip_comments(text: str) -> str:
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
    # 行注释；保留 http:// 之类（前面是冒号或斜杠时不剥）。
    text = re.sub(r"(?m)(^|[^:\\])//.*$", r"\1", text)
    return text


def parse_object(s: str, i: int):
    """s[i] == '{' → ([(dotted_key, raw_value_token)], end)。只解析字面量对象，数组/计算键保守跳过。"""
    out = []
    n = len(s)
    i += 1
    while i < n:
        while i < n and s[i] in " \t\r\n,":
            i += 1
        if i >= n:
            break
        if s[i] == "}":
            return out, i + 1
        if s.startswith("...", i):
            i = skip_expr(s, i)
            continue
        key = None
        if s[i] in "'\"`":
            q = s[i]
            j = i + 1
            buf = []
            while j < n:
                if s[j] == "\\":
                    buf.append(s[j:j + 2])
                    j += 2
                    continue
                if s[j] == q:
                    break
                buf.append(s[j])
                j += 1
            key = "".join(buf)
            i = j + 1
        elif s[i] == "[":
            depth = 0
            j = i
            while j < n:
                if s[j] == "[":
                    depth += 1
                elif s[j] == "]":
                    depth -= 1
                    if depth == 0:
                        break
                j += 1
            i = j + 1
        else:
            m = re.match(r"[A-Za-z_$][A-Za-z0-9_$]*", s[i:])
            if not m:
                i += 1
                continue
            key = m.group(0)
            i += len(key)
        while i < n and s[i] in " \t\r\n":
            i += 1
        if i < n and s[i] == ":":
            i += 1
            while i < n and s[i] in " \t\r\n":
                i += 1
            if i < n and s[i] == "{":
                sub, end = parse_object(s, i)
                if key is not None:
                    if sub:
                        out.extend((f"{key}.{p}", v) for p, v in sub)
                    else:
                        out.append((key, ""))
                i = end
            elif i < n and s[i] == "[":
                i = skip_balanced(s, i, "[", "]")
                if key is not None:
                    out.append((key, ""))
            else:
                start = i
                i = skip_expr(s, i)
                if key is not None:
                    out.append((key, s[start:i].strip()))
        else:
            if key is not None:
                out.append((key, ""))
            while i < n and s[i] not in ",}":
                i += 1
    return out, i


def skip_balanced(s: str, i: int, open_c: str, close_c: str) -> int:
    depth = 0
    while i < len(s):
        c = s[i]
        if c in "'\"`":
            q = c
            i += 1
            while i < len(s):
                if s[i] == "\\":
                    i += 2
                    continue
                if s[i] == q:
                    i += 1
                    break
                i += 1
            continue
        if c == open_c:
            depth += 1
        elif c == close_c:
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return i


def skip_expr(s: str, i: int) -> int:
    depth = 0
    while i < len(s):
        c = s[i]
        if c in "'\"`":
            q = c
            i += 1
            while i < len(s):
                if s[i] == "\\":
                    i += 2
                    continue
                if s[i] == q:
                    i += 1
                    break
                i += 1
            continue
        if c in "([{":
            depth += 1
        elif c in ")]}":
            if depth == 0:
                return i
            depth -= 1
        elif c == "," and depth == 0:
            return i
        elif c == "}" and depth == 0:
            return i
        i += 1
    return i


def collect_writes(roots):
    """返回 writes：[(key, file, line, raw_value)]；rows：[(key, file, line, applies, desc_i18n_key)]。
    文件级去重靠调用方。"""
    writes, rows = [], []
    patch_re = re.compile(r"patch\(\s*['\"]([A-Za-z0-9_.]+)['\"]\s*(?:,\s*([^,)]*))?")
    call_obj_re = re.compile(r"(?:patchConfig|setConfig)\(\s*\{")
    row_re = re.compile(r"<SettingRow\b[^>]*>", re.S | re.I)
    for root in roots:
        root = pathlib.Path(root)
        if not root.exists():
            continue
        for p in root.rglob("*"):
            if p.suffix not in (".svelte", ".ts") or ".test." in p.name or ".spec." in p.name:
                continue
            text = strip_comments(p.read_text(encoding="utf-8", errors="replace"))
            for m in patch_re.finditer(text):
                line = text[:m.start()].count("\n") + 1
                raw = (m.group(2) or "").strip()
                writes.append((m.group(1), str(p), line, raw))
            for m in call_obj_re.finditer(text):
                try:
                    sub, _ = parse_object(text, m.end() - 1)
                except Exception:
                    continue
                line = text[:m.start()].count("\n") + 1
                for k, v in sub:
                    writes.append((k, str(p), line, v))
            if p.suffix == ".svelte":
                for m in row_re.finditer(text):
                    tag = m.group(0)
                    line = text[:m.start()].count("\n") + 1
                    pm = re.search(r"path=(?:\"([^\"]+)\"|'([^']+)')", tag)
                    am = re.search(r"applies=(?:\"([^\"]+)\"|'([^']+)')", tag)
                    dm = re.search(r"description=\{t\(['\"]([^'\"]+)['\"]\)\}", tag)
                    if pm:
                        for key in (pm.group(1) or pm.group(2)).split(","):
                            rows.append((key.strip(), str(p), line,
                                         am and (am.group(1) or am.group(2)),
                                         dm and dm.group(1)))
    return writes, rows


def schema_exists(schema, path):
    node = schema
    for part in path.split("."):
        props = node.get("properties") if isinstance(node, dict) else None
        if not props or part not in props:
            return False
        node = props[part]
    return True


def is_dynamic(key):
    return any(ch in key for ch in "*<>{}[]$")


def restart_keys():
    try:
        text = (ROOT / RUST_SETTINGS).read_text(encoding="utf-8")
    except OSError:
        return []
    m = re.search(r"NEXT_START_KEYS[^=]*=\s*&\[(.*?)\]", text, re.S)
    return re.findall(r'"([^"]+)"', m.group(1)) if m else []


def is_restart(key, restarts):
    return any(key == p or key.startswith(p + ".") for p in restarts)


def session_keys(issues=None):
    """会话级性能键（单一真源）：Rust `listen/draft.rs` 的 `SESSION_TUNE_KEYS`。"""
    try:
        text = (ROOT / RUST_SESSION).read_text(encoding="utf-8")
    except OSError:
        return []
    m = re.search(r"SESSION_TUNE_KEYS[^=]*=\s*&\[(.*?)\]", text, re.S)
    if not m:
        if issues is not None:
            issues.append(f"{RUST_SESSION}: 解析不到 SESSION_TUNE_KEYS（门禁无法校验会话级键）")
        return []
    return re.findall(r'"([^"]+)"', m.group(1))


def timing_words(text):
    """一行文案里的时机等级：{'restart','next','now'} 的子集。"""
    found = set()
    if any(w in text for w in RESTART_WORDS):
        found.add("restart")
    if any(w in text for w in NEXT_WORDS):
        found.add("next")
    if any(w in text for w in NOW_WORDS):
        found.add("now")
    return found


def load_allowlist(root):
    path = pathlib.Path(root)
    if not path.is_file():
        return set()
    keys = set()
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        keys.add(re.split(r"[\s|]+", line, maxsplit=1)[0])
    return keys


def run_check(sources, spec_dir, schema_path, allowlist, root, i18n_path=None):
    issues = []
    schema = json.loads(pathlib.Path(schema_path).read_text(encoding="utf-8"))
    restarts = restart_keys()
    sessions = session_keys(issues)
    i18n = {}
    if i18n_path and pathlib.Path(i18n_path).is_file():
        i18n = json.loads(pathlib.Path(i18n_path).read_text(encoding="utf-8"))
    writes, rows = collect_writes(sources)

    # ① 键必须在 schema 里
    checked = 0
    for key, file, line, _ in writes + [(k, f, ln, a) for k, f, ln, a, _ in rows]:
        if is_dynamic(key):
            continue
        checked += 1
        if not schema_exists(schema, key):
            issues.append(f"{file}:{line}: 配置键不存在于 config.schema.json：{key}")
    if checked == 0 and any(pathlib.Path(s).exists() for s in sources):
        issues.append("没有扫描到任何配置键（路径或解析器坏了）")

    # ② 重复 writer（跨文件）→ allowlist
    by_key = {}
    for key, file, line, _ in writes:
        if is_dynamic(key) or "." not in key:
            continue
        by_key.setdefault(key, set()).add(file)
    for key, files in sorted(by_key.items()):
        if len(files) > 1 and key not in allowlist:
            where = ", ".join(sorted(pathlib.Path(f).name for f in files))
            issues.append(f"{where}: 同一配置键有多个写入实现：{key}（抽共享 helper 或登记 {ALLOWLIST}）")

    # ③ SettingRow 的 applies 与 启动期/会话级键 必须一致
    overlap = sorted(set(restarts) & set(sessions))
    if overlap:
        issues.append(f"SESSION_TUNE_KEYS 与 NEXT_START_KEYS 重叠：{', '.join(overlap)}"
                      "（同一键不能既是会话级又是启动期）")
    for key, file, line, applies, desc_key in rows:
        if is_dynamic(key):
            continue
        restart = is_restart(key, restarts)
        is_session = key in sessions
        if is_session and applies != "session":
            issues.append(f"{file}:{line}: 会话级键 {key} 必须标 applies=\"session\""
                          f"（下一场会议生效；会话开始时快照，见 {RUST_SESSION}）")
        if applies == "session" and not is_session:
            issues.append(f"{file}:{line}: 非会话级键 {key} 不得标 applies=\"session\""
                          "（只有 SESSION_TUNE_KEYS 是下一场会议生效）")
        if applies == "restart" and not restart:
            issues.append(f"{file}:{line}: 热生效键 {key} 标了 applies=\"restart\"（应 next/session）")
        if applies in ("next", "session") and restart:
            issues.append(f"{file}:{line}: 启动期键 {key} 标了 applies=\"{applies}\"（应 restart）")
        # ③ 续：行内描述文案（i18n）：时机词只能与键的时机等级一致，且不得与 applies 重复标注。
        desc = i18n.get(desc_key) if desc_key else None
        if desc:
            times = timing_words(desc)
            if times and applies:
                issues.append(f"{file}:{line}: 描述（{desc_key}）已写生效时机，又标 applies=\"{applies}\""
                              "（同一行只留一处时机）")
            if "restart" in times and not restart:
                issues.append(f"{file}:{line}: 热生效键 {key} 的描述（{desc_key}）写了「重开应用后生效」")
            if times & {"next", "now"} and restart:
                issues.append(f"{file}:{line}: 启动期键 {key} 的描述（{desc_key}）写了「下一句/立即生效」")
            if SESSION_WORD in desc and not is_session:
                issues.append(f"{file}:{line}: 非会话级键 {key} 的描述（{desc_key}）写了「{SESSION_WORD}」")
            if "now" in times and is_session:
                issues.append(f"{file}:{line}: 会话级键 {key} 的描述（{desc_key}）写了「立即生效」"
                              f"（应「{SESSION_WORD}」）")

    # ④ lang.peer='auto' 的第二种表示
    for key, file, line, raw in writes:
        if key == "lang.peer" and raw.strip("'\" ") == "auto":
            issues.append(f"{file}:{line}: 禁止 lang.peer='auto'（自动识别只写 lang.per_sentence=true）")

    # ⑥ applies 后缀文案真值（i18n）：词面必须与时机一致（P1-4「下一场会议生效」）。
    if i18n:
        for mode, (ik, word) in APPLIES_I18N.items():
            val = i18n.get(ik)
            if val is None:
                issues.append(f"{I18N}: 缺少 {ik}（applies=\"{mode}\" 的文案）")
            elif word not in val:
                issues.append(f"{I18N}: {ik} 须含「{word}」（applies=\"{mode}\"）")

    # ⑤ 生效时机词（specs）
    known = set(by_key) | set(restarts) | {
        "lang.mine", "lang.peer", "lang.per_sentence", "onboarding.step", "onboarding.done",
        "llm.tasks.translate.primary", "llm.tasks.translate.mode", "llm.tasks.translate.fallback",
        "hotkeys.confirm_send", "hotkeys.confirm_discard", "hotkeys.confirm_retranslate",
        "link.listen.scheme", "link.speak.scheme", "link.cloud.provider",
    }
    key_re = re.compile(r"(?<![A-Za-z0-9_.])((?:link|lang|llm|hotkeys|onboarding|perf|subtitle|speak)\.[A-Za-z0-9_.]+)")
    spec_paths = []
    sd = pathlib.Path(spec_dir)
    if sd.is_dir():
        spec_paths = sorted(sd.glob("*.md"))
    else:
        print(f"SKIP: {SPEC_DIR} 不存在，跳过设计文档时机交叉校验")
    timing_by_key = {}
    for p in spec_paths:
        for no, raw_line in enumerate(p.read_text(encoding="utf-8").splitlines(), 1):
            line = raw_line
            for neg in NEGATED_RESTART:
                line = line.replace(neg, "")
            has_restart = any(w in line for w in RESTART_WORDS)
            has_next = any(w in line for w in NEXT_WORDS)
            has_now = any(w in line for w in NOW_WORDS)
            if not (has_restart or has_next or has_now):
                continue
            keys = [k for k in key_re.findall(line) if not is_dynamic(k)]
            for key in keys:
                if is_restart(key, restarts) and (has_next or has_now):
                    issues.append(f"{p}:{no}: 启动期键 {key} 写了「下一句/下一场会议/立即生效」（矛盾）")
                if not is_restart(key, restarts) and has_restart:
                    issues.append(f"{p}:{no}: 热生效键 {key} 写了「重开应用后生效」（矛盾）")
                if key in sessions and has_now:
                    issues.append(f"{p}:{no}: 会话级键 {key} 写了「立即生效」（应「{SESSION_WORD}」）")
                timing_by_key.setdefault(key, set()).add(
                    "restart" if has_restart else ("next" if has_next else "now"))
            if has_restart and has_next:
                issues.append(f"{p}:{no}: 同一处同时写了「重开应用」和「下一句生效」（矛盾）")
            if has_restart and not keys and any(w in line for w in HOT_DOMAIN_WORDS):
                issues.append(f"{p}:{no}: 「重开应用」用在了服务商/凭据/方式/方案等热生效对象上（P-95 型）")
    for key, times in timing_by_key.items():
        if "restart" in times and ("next" in times or "now" in times):
            issues.append(f"配置键 {key} 在 specs 里同时出现「重开」与「下一句/下一场会议/立即」两种时机")
        if key in sessions and "next" in times and "now" in times:
            issues.append(f"会话级键 {key} 在 specs 里同时出现「下一场会议」与「立即生效」两种时机")
    return issues


def selftest():
    ok = True
    real_schema = ROOT / SCHEMA
    rust = ROOT / RUST_SETTINGS

    def case(name, sources, specs, expect, i18n_extra=None):
        nonlocal ok
        with tempfile.TemporaryDirectory() as td:
            td = pathlib.Path(td)
            src_root = td / "src"
            src_root.mkdir()
            for rel, text in sources.items():
                p = src_root / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(text, encoding="utf-8")
            spec_root = td / "specs"
            spec_root.mkdir()
            for rel, text in specs.items():
                p = spec_root / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(text, encoding="utf-8")
            i18n = {ik: word for ik, word in APPLIES_I18N.values()}
            i18n.update(i18n_extra or {})
            i18n_path = td / "i18n.json"
            i18n_path.write_text(json.dumps(i18n, ensure_ascii=False), encoding="utf-8")
            issues = run_check([src_root], spec_root, real_schema, set(), td, i18n_path)
            missing = [e for e in expect if not any(e in i for i in issues)]
            if missing:
                ok = False
                print(f"FAIL {name}")
                for e in missing:
                    print(f"  未检出：{e}")
                for i in issues:
                    print(f"  · {i}")
            else:
                print(f"ok   {name}")

    case("lang.peer='auto' 双表示", {
        "Settings.svelte": '<SettingRow title="peer" path="lang.peer" applies="next" />\n'
                           'patch(\'lang.peer\', \'auto\', \'set-lang-peer\')',
    }, {}, ["lang.peer", "auto"])
    case("重复 writer", {
        "a.svelte": "patch('link.cloud.provider', 'gemini', 'set-cloud-provider')",
        "b.svelte": "patch('link.cloud.provider', 'doubao', 'set-cloud-provider')",
    }, {}, ["多个写入实现", "link.cloud.provider"])
    case("时机冲突（§378 vs §724 型）", {}, {
        "主窗口.md": "| perf.diarization | 说话人区分 | 下一句生效 |\n"
                     "| link.listen.scheme | 方案 | 重开应用后生效 |\n",
    }, ["perf.diarization", "link.listen.scheme"])
    case("干净的合成输入", {
        "Settings.svelte": '<SettingRow title="scheme" path="link.listen.scheme" applies="next" />\n'
                           "patch('link.listen.scheme', 'cloud', 'set-lang-method-listen')",
    }, {
        "主窗口.md": "| perf.diarization | 说话人区分 | 重开应用后生效 |\n"
                     "| link.listen.scheme | 方案 | 保存后立即生效；会话中下一句生效 |\n",
    }, [])
    case("会话级键漏标 applies=\"session\"", {
        "Settings.svelte": '<SettingRow title="perf" path="perf.asr_share" />\n'
                           "patch('perf.asr_share', 'on', 'set-more-perf')",
    }, {}, ["perf.asr_share", 'applies="session"'])
    case("非会话键冒标 session", {
        "Settings.svelte": '<SettingRow title="speed" path="voice.speed" applies="session" />\n'
                           "patch('voice.speed', 1.0, 'set-voice-speed')",
    }, {}, ["voice.speed", '不得标 applies="session"'])
    case("描述与 applies 重复标时机", {
        "Settings.svelte": '<SettingRow title="perf" path="perf.asr_share" applies="session" '
                           "description={t('desc.dup')} />",
    }, {}, ["同一行只留一处时机"], {"desc.dup": SESSION_WORD})
    case("会话级键写立即生效（spec）", {}, {
        "主窗口.md": "| perf.asr_share | 省内存模式 | 保存后立即生效 |\n",
    }, ["perf.asr_share", "立即生效"])
    case("会话级键标 session 且 spec 口径一致", {
        "Settings.svelte": '<SettingRow title="perf" path="perf.asr_share" applies="session" />',
    }, {
        "主窗口.md": "| perf.asr_share | 省内存模式 | 下一场会议生效 |\n",
    }, [])
    return 0 if ok else 1


if SELFTEST:
    sys.exit(selftest())

issues = run_check([ROOT / p for p in UI_ROOTS], ROOT / SPEC_DIR,
                   ROOT / SCHEMA, load_allowlist(ROOT / ALLOWLIST), ROOT, ROOT / I18N)
if issues:
    print("配置真值门禁未通过：")
    for i in issues:
        print(f"  ✗ {i}")
    sys.exit(1)
print("配置真值门禁通过（键存在 / 无未登记重复 writer / 生效时机一致 / 无 lang.peer=auto）")
PY
