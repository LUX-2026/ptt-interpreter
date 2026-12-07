#!/usr/bin/env python3
"""界面文案必须走 i18n（`t('键')`），不得直接写在 .svelte 里。

扫描 apps/desktop/src 下的 .svelte，排除 windows/_gallery 开发画廊与测试夹具
（`__tests__/`、`*.test.*`、`*.spec.*`、`fixtures/`），跳过 node_modules；去掉注释
（`<!-- -->`、`/* */`，以及 `<script>` 与 Svelte `{…}` 表达式内、字符串与正则字面量之外的 `//`）后仍含汉字的行报 FAIL。
.ts 里的汉字（热键保留名镜像 Rust 表、热词 CSV 表头、供应商品牌名等）属数据/契约，不在本守卫范围。

用法：python3 -I scripts/py/check_hardcoded_cn.py <仓库根>
      python3 -I scripts/py/check_hardcoded_cn.py --selftest
退出码：0 通过；1 命中或根目录不存在；2 用法错误。
"""
from __future__ import annotations

import os
import re
import sys
import tempfile

CN = re.compile(r"[一-鿿]")
SCRIPT_BLOCK = re.compile(r"(<script\b[^>]*>)(.*?)(</script>)", re.S | re.I)
STYLE_BLOCK = re.compile(r"<style\b[^>]*>.*?</style>", re.S | re.I)
BLOCK_SPLIT = re.compile(
    r"(<script\b[^>]*>.*?</script>|<style\b[^>]*>.*?</style>)", re.S | re.I
)
SKIP_DIR_PARTS = {"node_modules"}
TEST_DIR_PARTS = {"__tests__", "fixtures", "__fixtures__"}
TEST_SUFFIXES = (".test.", ".spec.")
# A `/` starts a regex literal (not division) unless the previous token ends an
# expression: an operand, or a postfix `++`/`--`. A quote inside the literal must
# not open a string, or a following `//` comment would survive the scan and be
# reported as hardcoded UI text.
REGEX_PRECEDERS = set("(,=:[!&|?{};+-*%<>~^")
OPERAND_END = set(")]}'\"`_")


def regex_allowed(recent: str) -> bool:
    """`recent` is the last three non-space characters emitted."""
    if not recent:
        return True
    previous = recent[-1]
    if previous in "+-":
        postfix = len(recent) >= 2 and recent[-2] == previous
        before = recent[-3] if len(recent) >= 3 else ""
        return not (postfix and (before.isalnum() or before in OPERAND_END))
    return previous in REGEX_PRECEDERS


def remember(recent: str, char: str) -> str:
    return recent if char.isspace() else (recent + char)[-3:]


def skip_regex(text: str, index: int) -> int:
    """Return the index just past the JS regex literal that starts at `index`."""
    position = index + 1
    in_class = False
    while position < len(text):
        char = text[position]
        if char == "\\" and position + 1 < len(text):
            position += 2
            continue
        if char == "\n":
            return position
        if char == "[":
            in_class = True
        elif char == "]":
            in_class = False
        elif char == "/" and not in_class:
            position += 1
            while position < len(text) and text[position].isalpha():
                position += 1
            return position
        position += 1
    return position


def skip_dir(rel: str) -> bool:
    parts = rel.split("/") if rel != "." else []
    if any(part in SKIP_DIR_PARTS for part in parts):
        return True
    # Gallery is a developer harness, not shipping UI; match the directory, not a prefix.
    return rel == "windows/_gallery" or rel.startswith("windows/_gallery/")


def is_test(rel: str, name: str) -> bool:
    if any(part in TEST_DIR_PARTS for part in rel.split("/")):
        return True
    return any(suffix in name for suffix in TEST_SUFFIXES)


def strip_js_comments(code: str) -> str:
    """Remove JS comments outside strings and regex literals without shifting line numbers."""
    out: list[str] = []
    index = 0
    recent = ""
    while index < len(code):
        char = code[index]
        if char in ("'", '"', "`"):
            quote = char
            out.append(char)
            index += 1
            while index < len(code):
                out.append(code[index])
                if code[index] == "\\" and index + 1 < len(code):
                    out.append(code[index + 1])
                    index += 2
                    continue
                index += 1
                if code[index - 1] == quote:
                    break
            recent = remember(recent, quote)
            continue
        if code.startswith("//", index):
            end = code.find("\n", index)
            if end == -1:
                break
            out.append("\n")
            index = end + 1
            continue
        if code.startswith("/*", index):
            end = code.find("*/", index + 2)
            block = code[index:] if end == -1 else code[index:end + 2]
            out.append("\n" * block.count("\n"))
            index = len(code) if end == -1 else end + 2
            continue
        if char == "/" and regex_allowed(recent):
            end = skip_regex(code, index)
            out.append(code[index:end])
            recent = remember(recent, code[end - 1])
            index = end
            continue
        out.append(char)
        recent = remember(recent, char)
        index += 1
    return "".join(out)


def strip_markup_expressions(text: str) -> str:
    """Strip JS comments inside Svelte `{…}` expressions, leaving URLs in markup alone."""
    out: list[str] = []
    index = 0
    depth = 0
    quote: str | None = None
    recent = ""
    while index < len(text):
        char = text[index]
        if quote is not None:
            out.append(char)
            if char == "\\" and index + 1 < len(text):
                out.append(text[index + 1])
                index += 2
                continue
            if char == quote:
                quote = None
                recent = remember(recent, char)
            index += 1
            continue
        if depth:
            if char in ("'", '"', "`"):
                quote = char
                out.append(char)
                index += 1
                continue
            if text.startswith("//", index):
                end = text.find("\n", index)
                if end == -1:
                    break
                out.append("\n")
                index = end + 1
                continue
            if text.startswith("/*", index):
                end = text.find("*/", index + 2)
                block = text[index:] if end == -1 else text[index:end + 2]
                out.append("\n" * block.count("\n"))
                index = len(text) if end == -1 else end + 2
                continue
            if char == "/" and regex_allowed(recent):
                end = skip_regex(text, index)
                out.append(text[index:end])
                recent = remember(recent, text[end - 1])
                index = end
                continue
            depth += {"{": 1, "}": -1}.get(char, 0)
            out.append(char)
            recent = remember(recent, char)
            index += 1
            continue
        if char == "{":
            # Svelte block tags (`{#if}`, `{:else}`, `{/if}`, `{@html}`) are markup,
            # not JS expressions. Treating `{/if}` as an expression leaves `depth`
            # open and turns a later URL's `//` into a comment.
            if index + 1 < len(text) and text[index + 1] in "#:/@":
                end = text.find("}", index + 1)
                if end == -1:
                    out.append(text[index:])
                    break
                out.append(text[index:end + 1])
                recent = "}"
                index = end + 1
                continue
            depth = 1
            recent = "{"
        out.append(char)
        index += 1
    return "".join(out)


def strip_comments(text: str) -> str:
    text = re.sub(r"<!--.*?-->", lambda m: "\n" * m.group(0).count("\n"), text, flags=re.S)
    text = re.sub(r"/\*.*?\*/", lambda m: "\n" * m.group(0).count("\n"), text, flags=re.S)
    # `//` is a comment in <script> and inside `{…}` expressions, but not in
    # markup: stripping it there breaks URLs such as https://... and can hide
    # the Chinese text that follows them.
    out: list[str] = []
    for part in BLOCK_SPLIT.split(text):
        match = SCRIPT_BLOCK.fullmatch(part)
        if match:
            out.append(match.group(1) + strip_js_comments(match.group(2)) + match.group(3))
        elif STYLE_BLOCK.fullmatch(part):
            # CSS comments are only `/* */` (already removed); a `//` in a url()
            # is part of the URL, not a comment.
            out.append(part)
        else:
            out.append(strip_markup_expressions(part))
    return "".join(out)


def scan(root: str) -> list[str]:
    base = os.path.join(root, "apps", "desktop", "src")
    hits: list[str] = []
    for dp, _dn, fns in os.walk(base):
        rel = os.path.relpath(dp, base).replace(os.sep, "/")
        if skip_dir(rel):
            continue
        for fn in fns:
            if not fn.endswith(".svelte") or is_test(rel, fn):
                continue
            path = os.path.join(dp, fn)
            with open(path, encoding="utf8") as handle:
                body = strip_comments(handle.read())
            for number, line in enumerate(body.split("\n"), 1):
                if CN.search(line):
                    hits.append(f"{os.path.relpath(path, root)}:{number}")
    return sorted(hits)


def selftest() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        root = os.path.join(tmp, "repo")
        src = os.path.join(root, "apps", "desktop", "src")
        files = {
            "windows/Main.svelte": "<h1>你好</h1>",
            "windows/Clean.svelte": "<h1>{t('home.title')}</h1>",
            "windows/Comment.svelte": "<!-- 中文注释 -->\n<script>\n// 行内注释\nconst x = 1; // 中文\n</script>\n",
            "windows/ExprComment.svelte": "<button onclick={() => { // 中文注释\n op(); }}>x</button>",
            "windows/RegexQuote.svelte": '<script>\nconst quoted = /"/.test(value); // 中文注释\n</script>\n',
            "windows/ExprRegex.svelte": '<button onclick={() => { const q = /"/.test(v); // 中文注释\n op(); }}>x</button>',
            "windows/PostfixDivision.svelte": "<script>\nlet ratio = count++ / total; // 中文注释\n</script>\n",
            "windows/BlockUrl.svelte": "{#if visible}OK{/if}\nhttps://example.com/中文",
            "windows/StringQuote.svelte": '<script>\nconst label = "中文"; // 注释\n</script>\n',
            "windows/Url.svelte": '<a href="https://example.com">帮助</a>',
            "windows/StyleUrl.svelte": "<style>\n.x { background: url(https://cdn.example.com/中文.png); }\n</style>",
            "windows/node_modules/Vendored.svelte": "<p>第三方</p>",
            "windows/__tests__/Fixture.svelte": "<p>夹具</p>",
            "windows/Widget.test.svelte": "<p>测试</p>",
            "windows/_gallery/Dev.svelte": "<p>画廊</p>",
            "windows/_gallery_helpers/Dev.svelte": "<p>画廊辅助</p>",
        }
        for rel, body in files.items():
            path = os.path.join(src, rel)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w", encoding="utf8") as handle:
                handle.write(body)
        hits = scan(root)
        expected = [
            "apps/desktop/src/windows/BlockUrl.svelte:2",
            "apps/desktop/src/windows/Main.svelte:1",
            "apps/desktop/src/windows/StringQuote.svelte:2",
            "apps/desktop/src/windows/StyleUrl.svelte:2",
            "apps/desktop/src/windows/Url.svelte:1",
            "apps/desktop/src/windows/_gallery_helpers/Dev.svelte:1",
        ]
        if hits != expected:
            print(f"selftest 失败：期望 {expected}，实际 {hits}", file=sys.stderr)
            return 1
    print("selftest: all cases passed")
    return 0


def main() -> int:
    if len(sys.argv) > 1 and sys.argv[1] == "--selftest":
        return selftest()
    root = sys.argv[1] if len(sys.argv) > 1 else "."
    base = os.path.join(root, "apps", "desktop", "src")
    if not os.path.isdir(base):
        print(f"FAIL: 扫描根不存在：{base}", file=sys.stderr)
        return 1
    hits = scan(root)
    for hit in hits:
        print(f"FAIL: {hit} 含硬编码中文（界面文案须走 i18n）")
    if hits:
        print("下一步：把文案挪进 apps/desktop/src/lib/i18n/zh-CN.json 并改用 t('键')；确属开发画廊请放在 windows/_gallery。")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
