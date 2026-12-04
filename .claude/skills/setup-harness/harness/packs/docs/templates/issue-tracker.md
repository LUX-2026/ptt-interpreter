# 追踪器约定

> 本文回答：本项目的票和欠账记在哪、怎么建、怎么取；工具说「发到 tracker」时该做什么

## 默认：仓库里的 Markdown

| 东西 | 位置 | 说明 |
|---|---|---|
| 一次交付的规格与票 | `{role:scratch}<YYYYMMDD-名字>/` | 一票一文件，放 `issues/` 下；票的字段与状态词以 planning 包为准 |
| 没开票的欠账 | `{role:backlog}<类型>/<YYYY-MM-DD>/<编号>-<标题>.md` | 类型：`bug` / `improve` / `tech` / `agent`；状态词见 `triage-labels.md` |

- 工具说「发到 tracker」：要交付的进当轮 `{role:scratch}` 目录；只是登记的进 `{role:backlog}`。目录不存在就建，不另建索引页，`ls` 就是索引。
- 工具说「取某张票」：直接读对应路径。
- 编号用 `.harness/packs/docs/scripts/next-id.sh` 出。
- 讨论追加在文件底部 `## 讨论` 之下，不改上面的正文。

## 项目用远端追踪器时

团队已经在用远端追踪器（GitHub Issues、Jira 等）的，以远端为准，在 `{role:repo-rules}` 登记一张映射表，至少写清：

| 项 | 本项目怎么做 |
|---|---|
| 票建在哪 | <远端项目或仓库> |
| 欠账建在哪 | <远端，或仍用 `{role:backlog}`> |
| 状态词对应 | <本地状态词 → 远端状态或标签> |
| 谁有权建、关 | <角色> |

登记之后，规则里写的 `{role:backlog}` 一律按映射理解；两边不各记一份。
