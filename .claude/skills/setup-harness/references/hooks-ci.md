# 接入 CI 与预提交（可选）

> 本文回答：用户想让 harness 校验自动跑时，怎么接到项目已有的机制上

接不接、接到哪，只在安装时问用户：plan 把「把 `gate --fast` 接进某个钩子管理器」列为可选操作（`wire_options`），用户点头才用 `plan --wire <名字>` 写，**接到项目已有的机制上**，不另起一套；卸载时撤掉这一行。CI 只打印片段（`ci_snippet`），不改 CI 文件。

## Claude Code 会话钩子（推荐，最强的一层）

规则靠 agent 自觉，钩子是机制。三只钩子都只读、出错放行、没装 harness 的仓静默：

- **SessionStart → `brief --hook`**：新会话、清屏、压缩后注入主链进度和防腐警告数（红线已在 AGENTS.md 里时不重复）；新会话时在 `.git/` 里记下会话前已有的改动。
- **PreToolUse(Bash) → `guard`**：命令碰红线 2 时让 Claude Code 先问用户——整批 `add -A` / `add .` / `commit -a`、`stash`、`reset --hard`、`clean -f`、强推、`checkout .` / `restore .`，以及 `rm` / `mv` 会话前就有的改动。命中时默认「问用户」；`plan --guard deny` 改成直接拒绝，`--guard off` 关闭（写进 `.harness/config.json`）。项目在「覆盖登记」里约定了某个做法（例如统一 `git add -A`）时，对应话题放行：装前调查裁定 override 会自动写进 config 的 `guard_allow`，也可 `plan --guard-allow stash,+force-push,-x`（话题：`add-all`、`commit-all`、`stash`、`reset-hard`、`clean`、`force-push`、`discard`、`preexisting`）。
- **Stop → `stop`**：收尾门。读会话记录里用户的话和 agent 最后一条回复：止血却没在 `docs/backlog/` 新建文件、「只审不改」的意见缺「规格场景缺口」「测试缺口」、P0 修复汇报缺变异验收，就拦一次让 agent 补（只拦一次，不会死循环）。按关键词判断情境，认不出的不拦。评测里 hook 组 S18、S25 由 0 分到全过靠它。
- **首次 / 升级后的第一个会话**：SessionStart 额外提示 agent 先跟用户交代装了什么或这次升级变了什么，每个版本只说一次（记在 `.git/harness-seen-version`）。

装了插件（`pack-plugin`）就自带这三只钩子。不用插件时，经用户同意写进项目的 `.claude/settings.json`（团队共享）或 `.claude/settings.local.json`（只对自己）：

```json
{
  "hooks": {
    "SessionStart": [{"matcher": "startup|resume|clear|compact", "hooks": [
      {"type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.harness/harness.py\" brief --hook --root \"$CLAUDE_PROJECT_DIR\"", "timeout": 20}]}],
    "Stop": [{"hooks": [
      {"type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.harness/harness.py\" stop --root \"$CLAUDE_PROJECT_DIR\"", "timeout": 10}]}],
    "PreToolUse": [{"matcher": "Bash", "hooks": [
      {"type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.harness/harness.py\" guard --root \"$CLAUDE_PROJECT_DIR\"", "timeout": 10}]}]
  }
}
```

已有 `hooks` 的，合并进去，不覆盖用户原有的钩子。守卫只认得出写法，认不出意图：它是兜底，不替代红线本身。

## 要跑什么

一条命令跑安装时定下的检查清单（config 的 `checks`）：

```bash
python3 .harness/harness.py gate --fast   # 提交前：只跑 fast 档，目标 10 秒内
python3 .harness/harness.py gate --full   # CI、收工：全部，含 validate 与 trace
```

清单 = 推断的门禁命令（`npm test`、`terraform validate`…）+ 内置防腐检查（validate、trace、红线脚本）+ agent 为本仓提出的专属检查（脚本在 `<repo-rules>/checks/`）。改清单：`plan --checks +名字[:fast|full],-名字`。fast 档超时会提示哪几条最慢、建议移到 full，不会私自删检查。旧安装没有清单时只跑内置检查。

## 已有钩子管理器

detect 输出的 `hook_managers` 会列出用的是哪种；plan 能安全追加时直接写（用户同意后），否则把片段放进 `wire_manual` 让你手工合并。

**husky / 裸钩子目录**（`.husky/pre-commit`、`.githooks/pre-commit` 末尾追加一行）：

```sh
python3 .harness/harness.py gate --fast
```

**lefthook**（`lefthook.yml`；已有 `pre-commit:` 段时只给片段，加进它的 `commands`）：

```yaml
pre-commit:
  commands:
    harness-gate:
      run: python3 .harness/harness.py gate --fast
```

**pre-commit 框架**（`.pre-commit-config.yaml`；`repos` 是最后一个顶层键时自动追加，否则只给片段）：

```yaml
  - repo: local
    hooks:
      - id: harness-gate
        name: harness gate --fast
        entry: python3 .harness/harness.py gate --fast
        language: system
        pass_filenames: false
```

## CI

在已有流水线里加一步，例如 GitHub Actions：

```yaml
- name: harness gate
  run: python3 .harness/harness.py gate --full
```

`trace` 在仓里还没有规格时直接通过，可以先接上。

## 没有任何钩子管理器

不要设置 `core.hooksPath`。建议用户把 `gate --fast` 写进项目已有的检查脚本（如 `make check`），并登记在 `repo-rules` 的命令小节。
