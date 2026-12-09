#!/usr/bin/env python3
"""把 Rust 源码里的「非测试源码」输出到 stdout：跳过被 #[cfg(test)] 修饰的那一个 item，其余原样保留。

用法：python3 strip_rust_nontest.py [--separator] [FILE ...]
  - 无 FILE 时读 stdin；有 FILE 时按顺序读这些文件（读不到 → stderr + 退出 2）。
  - --separator：文件之间输出一行 \x1e（记录分隔符）。给按文件累计的 awk（scripts/check-contract-drift.sh
    的 ts_typed.awk，R5「单文件共现」）保留文件边界用；不分文件累计的调用方不要加。

为什么不是「遇到行首 #[cfg(test)] 就丢掉文件剩余」（旧 awk 语义）：文件中部出现一个 #[cfg(test)]
辅助函数/模块时，它后面的生产代码会被一起遮掉，配置键读者因此被误报「没有读者」（P-57③，
2026-11-15 meeting_detect.rs 的 test_serial 事件）。

跳过规则（保守、按块结构配平）：
  1. #[cfg(test)] 之后可能还有其它属性行、空行、注释，然后才是 item；这些等待行与 item 一起丢弃。
  2. item 从 mod/fn/impl/static/const/struct/enum/trait/use/extern/union/macro_rules 关键字开始
     （可带 pub/pub(...) 与 unsafe/async 修饰）。关键字后必须跟声明形态才认：空白、`{`、`<`
     （macro_rules 另允许 `!`）。**只认这些形态**：`union:` / `macro_rules:` 这类同名字段不进跳过
     逻辑，原样输出该字段行（不吞后面的生产代码）。
  3. `#[cfg(test)]` 也可以修饰一个块语句（`#[cfg(test)] { ... }`，可出现在函数体里）：`{` 开头同样
     进入跳过逻辑，整块按花括号配平丢弃（#121）。
  4. 以 `;` 结束且没有 `{` 的单行 item（mod tests; / use a::b; / static X: T = f();）只丢该行。
  5. 有定界符的 item/块按**首个出现的定界符种类**配平（`{` / `(` / `[`）：macro_rules 允许用括号或
     方括号作 body，同种定界符配平到 0 层；其它种类（含 `(`/`[` 块里的花括号）不参与结束判定，
     避免 `() => (42);` 这类臂把块提前/过晚闭合。字符串、字符字面量、行注释、块注释（可嵌套）、
     raw string（r".." / r#".."#）里的定界符不计入配平。
  6. 跳过区域与后续生产代码在同一行时（`#[cfg(test)] { ... } let _ = ..;` 或同行 item），闭合符之后
     的剩余文本继续按普通源码处理，不得整行丢掉（check-contract-drift.sh 的 R5 会因此漏读者）。

已知局限（最小可靠处理，遇到再补）：
  - 只在「一行以 #[cfg(test)] 开头」时识别属性；多行属性里写 cfg(test)、或在多行字符串/注释内部出现
    行首 #[cfg(test)] 的极端写法识别不到。
  - 字符串前缀仅处理 r/b/r# 的常见形态；b'..' 字节字符按普通字符字面量处理。
"""

import sys

_SEP = "\x1e"

_ITEM_KEYWORDS = (
    "mod",
    "fn",
    "impl",
    "static",
    "const",
    "struct",
    "enum",
    "trait",
    "use",
    "extern",
    "union",
    "macro_rules",
)
_CFG_TEST = "#[cfg(test)]"
_DELIM_CLOSE = {"{": "}", "(": ")", "[": "]"}


def _strip_leading_attrs(text):
    """去掉开头的连续属性 #[...]（支持方括号嵌套），返回剩余文本。"""
    i = 0
    n = len(text)
    while text.startswith("#[", i):
        depth = 0
        j = i + 1
        while j < n:
            ch = text[j]
            if ch == "[":
                depth += 1
            elif ch == "]":
                depth -= 1
                if depth == 0:
                    j += 1
                    break
            j += 1
        i = j
        while i < n and text[i] in " \t":
            i += 1
    return text[i:]


def _is_noise(stripped):
    """#[cfg(test)] 与 item 之间允许出现的行：空行、注释、其它属性。"""
    if stripped == "":
        return True
    return stripped.startswith("//") or stripped.startswith("/*") or stripped.startswith("*") or stripped.startswith("#")


def _strip_modifiers(text):
    """去掉 pub/pub(..)/default/unsafe/async 修饰；`pub(` 不闭合时返回 None。"""
    rest = text
    while True:
        if rest.startswith("pub("):
            close = rest.find(")")
            if close < 0:
                return None
            rest = rest[close + 1:].lstrip()
            continue
        if rest.startswith("pub ") or rest == "pub":
            rest = rest[3:].lstrip()
            continue
        if rest.startswith("default "):
            rest = rest[8:].lstrip()
            continue
        break
    # unsafe/async 可出现在 fn/impl/trait 之前（顺序固定为 unsafe async）
    for mod in ("unsafe ", "async "):
        if rest.startswith(mod):
            rest = rest[len(mod):].lstrip()
    return rest


def _starts_item(text):
    """text 是否以保守 item 关键字开头（允许 pub/pub(..) 与 unsafe/async/default 修饰）。

    关键字后必须跟声明形态（空白、`{`、`<`；macro_rules 另允许 `!`）才算 item：
    `union: u8` 这类同名字段必须继续走字段回退路径，不能被当成 item 吞掉后面的生产代码。
    """
    rest = _strip_modifiers(text)
    if rest is None:
        return False
    for kw in _ITEM_KEYWORDS:
        if not rest.startswith(kw):
            continue
        after = rest[len(kw):]
        if kw == "macro_rules":
            return after.startswith("!")
        return after == "" or after[0] in " \t{<"
    return False


def _is_macro_rules(text):
    rest = _strip_modifiers(text)
    return rest is not None and rest.startswith("macro_rules!")


class _Scanner:
    """跨行跟踪一个 item/块的外层定界符配平，忽略字符串/字符字面量/注释里的定界符。

    `kind` 是外层定界符（`{` / `(` / `[`），`None` 表示尚未确定：macro_rules 的 body 可以是三种
    之一，首个出现的开定界符即为其种类。只配平同种定界符——`(`/`[` 块里的花括号不参与结束判定。
    """

    def __init__(self, kind=None):
        self.kind = kind
        self.depth = 0
        self.opened = False
        self.block_comment = 0   # >0：块注释嵌套层数
        self.in_string = False
        self.raw_hashes = None   # int：raw string 的 # 个数；None：不在 raw string 里

    def feed(self, line):
        """返回 (是否已闭合, 闭合符之后的下标)；未闭合返回 (False, None)。"""
        i = 0
        n = len(line)
        while i < n:
            ch = line[i]
            if self.block_comment:
                if ch == "/" and i + 1 < n and line[i + 1] == "*":
                    self.block_comment += 1
                    i += 2
                    continue
                if ch == "*" and i + 1 < n and line[i + 1] == "/":
                    self.block_comment -= 1
                    i += 2
                    continue
                i += 1
                continue
            if self.raw_hashes is not None:
                if ch == '"':
                    j = i + 1
                    seen = 0
                    while j < n and line[j] == "#" and seen < self.raw_hashes:
                        seen += 1
                        j += 1
                    if seen == self.raw_hashes:
                        self.raw_hashes = None
                        i = j
                        continue
                i += 1
                continue
            if self.in_string:
                if ch == "\\":
                    i += 2
                    continue
                if ch == '"':
                    self.in_string = False
                i += 1
                continue
            # 普通代码
            if ch == "/" and i + 1 < n and line[i + 1] == "/":
                break  # 行尾注释，其余忽略
            if ch == "/" and i + 1 < n and line[i + 1] == "*":
                self.block_comment = 1
                i += 2
                continue
            if ch in ("r", "b"):
                k = i + 1 if ch == "b" else i  # b".." 没有 r：交给下面的普通 '"' 分支
                if k < n and line[k] == "r":
                    k += 1
                    hashes = 0
                    while k < n and line[k] == "#":
                        hashes += 1
                        k += 1
                    if k < n and line[k] == '"':
                        self.raw_hashes = hashes
                        i = k + 1
                        continue
            if ch == '"':
                self.in_string = True
                i += 1
                continue
            if ch == "'":
                # 字符字面量（'{'、'}'、'\n'、'\''）vs 生命周期（'a、'static）
                if i + 2 < n and line[i + 1] == "\\":
                    j = i + 2
                    if j < n and line[j] == "x":
                        j += 3
                    elif j < n and line[j] == "u":
                        close = line.find("}", j)
                        j = close + 1 if close >= 0 else j + 1
                    else:
                        j += 1
                    if j < n and line[j] == "'":
                        i = j + 1
                        continue
                    i += 1
                    continue
                if i + 2 < n and line[i + 2] == "'":
                    i += 3
                    continue
                i += 1
                continue
            if ch in "({[":
                if self.kind is None:
                    self.kind = ch
                if ch == self.kind:
                    self.depth += 1
                    self.opened = True
                i += 1
                continue
            if ch in ")}]":
                if self.kind is not None and ch == _DELIM_CLOSE[self.kind]:
                    self.depth -= 1
                    if self.opened and self.depth == 0:
                        return True, i + 1
                i += 1
                continue
            i += 1
        return False, None


class _Stripper:
    """逐行处理；跳过一个 item/块时可以跨行，闭合后同一行的剩余文本继续按普通行处理。"""

    def __init__(self, out):
        self.out = out
        self.buffering = False
        self.buffered = []
        self.skipping = False
        self.scanner = None

    def run(self, lines):
        for line in lines:
            self._line(line)
        for b in self.buffered:
            self.out.write(b)

    def _start_skip(self, text, kind=None):
        """从 text 开始跳过。同一行闭合时返回闭合后的剩余文本；否则返回 None 并进入跳过态。"""
        self.scanner = _Scanner(kind)
        closed, at = self.scanner.feed(text)
        if closed:
            return text[at:]
        if self.scanner.kind == "{" and not self.scanner.opened and ";" in text:
            # mod tests; / use a::b; / static X: T = f(); 这类单行 item：只丢该行。
            return ""
        self.skipping = True
        return None

    def _line(self, line):
        while True:
            if self.skipping:
                closed, at = self.scanner.feed(line)
                if not closed:
                    return
                self.skipping = False
                rest = line[at:]
                if rest.strip() == "":
                    return
                line = rest
                continue

            stripped = line.strip()

            if self.buffering:
                if _is_noise(stripped):
                    self.buffered.append(line)
                    return
                candidate = _strip_leading_attrs(stripped)
                if candidate.startswith("{"):
                    # 块形态的 #[cfg(test)]（可出现在函数体里）：属性等待行与整块一起丢弃。
                    self.buffered = []
                    self.buffering = False
                    rest = self._start_skip(candidate + "\n", "{")
                    if rest is None or rest.strip() == "":
                        return
                    line = rest
                    continue
                if _starts_item(candidate):
                    self.buffered = []
                    self.buffering = False
                    kind = None if _is_macro_rules(candidate) else "{"
                    rest = self._start_skip(candidate + "\n", kind)
                    if rest is None or rest.strip() == "":
                        return
                    line = rest
                    continue
                # 保守规则：#[cfg(test)] 修饰的是字段/参数等非 item 形态 → 原样输出，不吞生产代码
                for b in self.buffered:
                    self.out.write(b)
                self.buffered = []
                self.buffering = False
                # 落到下面的普通行处理

            if stripped.startswith(_CFG_TEST):
                remainder = _strip_leading_attrs(stripped[len(_CFG_TEST):]).strip()
                if remainder == "" or remainder.startswith("//"):
                    self.buffering = True
                    self.buffered = [line]
                    return
                if remainder.startswith("{"):
                    # 同行块形态（#[cfg(test)] { ... }）：按花括号配平整块丢弃。
                    rest = self._start_skip(remainder + "\n", "{")
                    if rest is None or rest.strip() == "":
                        return
                    line = rest
                    continue
                if _starts_item(remainder):
                    kind = None if _is_macro_rules(remainder) else "{"
                    rest = self._start_skip(remainder + "\n", kind)
                    if rest is None or rest.strip() == "":
                        return
                    line = rest
                    continue
                self.out.write(line)
                return

            self.out.write(line)
            return


def strip_stream(lines, out):
    _Stripper(out).run(lines)


def main(argv):
    separator = False
    files = []
    for a in argv[1:]:
        if a == "--separator":
            separator = True
        elif a in ("-h", "--help"):
            sys.stdout.write(__doc__)
            return 0
        elif a.startswith("--"):
            sys.stderr.write("strip_rust_nontest: 未知参数 %s\n" % a)
            return 2
        else:
            files.append(a)

    out = sys.stdout
    if not files:
        strip_stream(sys.stdin, out)
        return 0

    for idx, path in enumerate(files):
        try:
            with open(path, "r", encoding="utf-8", errors="replace") as fh:
                if separator and idx > 0:
                    out.write(_SEP + "\n")
                strip_stream(fh, out)
        except OSError as exc:
            sys.stderr.write("strip_rust_nontest: 读不到 %s：%s\n" % (path, exc))
            return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
