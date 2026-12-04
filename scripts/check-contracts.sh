#!/usr/bin/env bash
# 契约一致性检查（公开仓版）：spec 自身一致性 + 代码注册表 ↔ spec 双向漂移。
# 检查：errors.md 错误码可解析、config.schema.json 键可解析、ipc 信封、已废弃写法、db.sql / JSON 有效性、
#       设置默认值与区间同源、命令/事件/错误码/配置键漂移对照（scripts/check-contract-drift.sh）。
# 用法：bash scripts/check-contracts.sh [--docs-only] [--help]
#   --docs-only  快速档：跳过代码侧扫描（漂移对照、设置默认值生成检查），只跑 spec 自身检查。
# 只读（临时文件用 mktemp 并在退出时清理）、不联网。依赖 jq、sqlite3、python3。
# 退出码：0 通过；1 有契约漂移（输出 FAIL: 行）；2 用法错误/缺依赖/缺文件。
# [公开仓] 原脚本依赖界面文档/agent 文档/ADR/backlog/票/archive 的交叉核对已移除：公开仓不发布这些文档。
# [公开仓] 术语、SSOT、文档链接、约束一致性、文档索引与体积检查已移除：对应文档与脚本不随公开仓发布。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
ensure_utf8_locale
DOCS_ONLY=0
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --docs-only) DOCS_ONLY=1 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
need_cmd jq "brew install jq"
need_cmd sqlite3 "macOS 自带；缺失请检查 PATH"
for f in spec/errors.md spec/config.schema.json spec/ipc.md spec/db.sql spec/models-manifest.json; do
  [ -f "$f" ] || need_user "缺少契约检查依赖的文件 ${f}（git status 看是否被误删/移动）"
done
fail=0
err(){ echo "FAIL: $*"; fail=1; }
# spec/ipc.md 已切成 spec/ipc/*.md 分册（索引页 + 分册合集）；解析命令表/事件/信封时读合集
IPC_ALL=$(cat spec/ipc.md; for f in spec/ipc/*.md; do [ -f "$f" ] && cat "$f"; done; true)

# 1. errors.md 错误码表可解析（原与界面文档的双向核对已移除：公开仓不发布界面文档）
e_codes=$(grep -oE '^\| (E_[A-Z_]+) \|' spec/errors.md | grep -oE 'E_[A-Z_]+' | sort -u) || true
[ -n "$e_codes" ] || err "spec/errors.md 里没有解析出任何错误码（表格格式变了？）"
e_count=$(printf '%s\n' "$e_codes" | sed '/^$/d' | wc -l | tr -d ' ')
echo "INFO: spec/errors.md 解析出 ${e_count} 个错误码"

# 2. config.schema.json 叶子键可解析（原与界面文档的对照已移除：公开仓不发布界面文档）
make_tmp_file SCHEMA_KEYS
jq -r '[paths|select(length>=2 and .[-2]=="properties")|map(select(.!="properties"))|join(".")]|.[]' spec/config.schema.json | sort -u > "$SCHEMA_KEYS"
[ -s "$SCHEMA_KEYS" ] || err "没有从 config.schema.json 解析出任何键"
echo "INFO: config.schema.json 解析出 $(wc -l < "$SCHEMA_KEYS" | tr -d ' ') 个叶子键"

# 3. ipc.md 事件信封必须含 chain（原与界面文档的事件名对照已移除）
grep -q 'chain:"speak"' <<<"$IPC_ALL" || err "ipc.md 信封缺 chain"

# 4. 已废弃写法不得残留（只扫 spec；公开仓无界面文档）
if grep -rnE '启用 150ms|--token <随机|`device\.benchmark`' spec/*.md $(ls spec/ipc/*.md 2>/dev/null) | grep -vE 'migrations.md|已从|已移出|已废弃'; then err "发现已废弃写法"; fi

# 5. JSON/SQL 有效性
jq empty spec/config.schema.json spec/models-manifest.json >/dev/null || err "JSON 无效"
sqlite3 :memory: < spec/db.sql >/dev/null || err "db.sql 无效"

# 6. 受跟踪文档必须是合法 UTF-8：截断的多字节/NEL 会让 grep 把文件当 binary 跳过。
utf8_bad="$(python3 - <<'PYEOF'
import os, subprocess, sys
files = subprocess.run(["git", "ls-files", "-z", "*.md"], capture_output=True).stdout.split(b"\0")
bad = []
for raw in files:
    if not raw:
        continue
    name = raw.decode("utf-8", "surrogateescape")
    if not os.path.isfile(name):
        continue
    try:
        open(name, "rb").read().decode("utf-8")
    except UnicodeDecodeError:
        bad.append(name)
sys.stdout.write(" ".join(sorted(bad)))
PYEOF
)" || utf8_bad=""
[ -z "$utf8_bad" ] || err "以下文档不是合法 UTF-8（grep 会当二进制跳过）：${utf8_bad}"

# 7. 设置页默认值/数值区间表须与 schema 同源（代码侧，--docs-only 跳过）
if [ "$DOCS_ONLY" = 0 ]; then
  python3 scripts/gen-settings-defaults.py --check || err "defaults.generated.json 与 schema 不一致。下一步：python3 scripts/gen-settings-defaults.py"
  python3 scripts/gen-settings-ranges.py --check || err "ranges.generated.json 与 schema 不一致。下一步：python3 scripts/gen-settings-ranges.py"
fi

# 8. 代码注册表 ↔ spec 双向漂移（命令/事件/错误码/配置键；豁免见 scripts/contract-exemptions.txt）
if [ "$DOCS_ONLY" = 0 ]; then
  if ! bash scripts/check-contract-drift.sh; then
    err "代码注册表与 spec 漂移（见上方 FAIL 行）。下一步：先改 spec 再改代码，或把确属已知欠账的登记到 scripts/contract-exemptions.txt（须写理由）"
  fi
fi

[ $fail -eq 0 ] && echo "check-contracts: OK" || { echo "check-contracts: FAILED"; exit 1; }
