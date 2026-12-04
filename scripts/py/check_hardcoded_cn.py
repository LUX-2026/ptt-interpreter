#!/usr/bin/env python3
"""硬编码中文守卫（独立脚本，也可接入自定义检查流程）。

界面文案必须走 i18n（`t('键')`），不得直接写在 .svelte 里。扫描 apps/desktop/src 下的 .svelte
（排除 windows/_gallery 开发画廊、测试夹具），去掉注释（`<!-- -->`、`/* */`、`//` 行尾）后仍含汉字的行报 FAIL。
.ts 里的汉字（热键保留名镜像 Rust 表、热词 CSV 表头、供应商品牌名等）属数据/契约，不在本守卫范围。

用法：python3 -I scripts/py/check_hardcoded_cn.py <仓库根>
退出码：0 通过；1 命中（输出 FAIL: 文件:行 与下一步）。
"""
import os
import re
import sys

CN = re.compile(r'[一-鿿]')


def scan(root: str) -> list[str]:
    base = os.path.join(root, 'apps', 'desktop', 'src')
    hits: list[str] = []
    for dp, _dn, fns in os.walk(base):
        rel = os.path.relpath(dp, base).replace(os.sep, '/')
        if rel.startswith('windows/_gallery') or '/node_modules' in rel:
            continue
        for fn in fns:
            if not fn.endswith('.svelte') or '.test.' in fn:
                continue
            p = os.path.join(dp, fn)
            s = open(p, encoding='utf8').read()
            s = re.sub(r'<!--.*?-->', lambda m: '\n' * m.group(0).count('\n'), s, flags=re.S)
            s = re.sub(r'/\*.*?\*/', lambda m: '\n' * m.group(0).count('\n'), s, flags=re.S)
            for i, line in enumerate(s.split('\n'), 1):
                line = re.sub(r'(^|\s)//.*$', '', line)
                if CN.search(line):
                    hits.append(f"{os.path.relpath(p, root)}:{i}")
    return sorted(hits)


def main() -> int:
    root = sys.argv[1] if len(sys.argv) > 1 else '.'
    hits = scan(root)
    for h in hits:
        print(f'FAIL: {h} 含硬编码中文（界面文案须走 i18n）')
    if hits:
        print('下一步：把文案挪进 apps/desktop/src/lib/i18n/zh-CN.json 并改用 t(\'键\')；确属开发画廊请放在 windows/_gallery。')
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
