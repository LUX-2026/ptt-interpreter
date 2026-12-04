// 纪要导出（Markdown / 纯文本）：输出须与 crates/minutes/src/export.rs 的 `to_markdown` / `to_plain_text`
// 逐字一致（测试 export.test.ts 里用同一组样例断言），这样前端复制/导出与后端 `minutes_export` 结果相同。
import { t } from '$lib/i18n';
import { KIND_ORDER, type MinutesItem, type MinutesKind } from '$lib/minutes-panel/types';

// 导出文案语言（P3-v1-07-9）：标题/分组名走 i18n（v1 只有 zh-CN），`crates/minutes/src/export.rs` 的后端导出也写死中文标题，
// 两边一致即可；v1 不做导出多语言，切 UI 语言时需同时改前后端并更新 export.test.ts 的样例。
// 空白规则（P3-v1-07-6）：导出时把条目里所有空白折叠成单个空格（`oneLine`）；后端 `edit_item` 保存时只把控制字符换成空格、
// 并 trim/截断 200 字，不折叠连续空格——存的是用户的原样，导出才折叠，所以两处规则故意不同。
const oneLine = (s: string) => s.split(/\s+/).filter(Boolean).join(' ');

function groupTitle(kind: MinutesKind): string {
  return t(`minutes.kind.${kind}` as const);
}

function rows(items: MinutesItem[], kind: MinutesKind): string[] {
  return items
    .filter((i) => i.kind === kind)
    .map((it) => {
      const line = oneLine(it.text);
      if (kind === 'todo') return `- [${it.state !== 'open' ? 'x' : ' '}] ${line}`;
      return `- ${line}`;
    });
}

export function minutesToMarkdown(items: MinutesItem[]): string {
  let out = `# ${t('export.title.minutes')}\n`;
  let any = false;
  for (const kind of KIND_ORDER) {
    const r = rows(items, kind);
    if (r.length === 0) continue;
    any = true;
    out += `\n## ${groupTitle(kind)}\n\n${r.join('\n')}\n`;
  }
  if (!any) out += `\n${t('export.minutes.none')}\n`;
  return out;
}

export function minutesToText(items: MinutesItem[]): string {
  let out = `${t('export.title.minutes')}\n`;
  let any = false;
  for (const kind of KIND_ORDER) {
    const r = rows(items, kind);
    if (r.length === 0) continue;
    any = true;
    out += `\n【${groupTitle(kind)}】\n${r.join('\n')}\n`;
  }
  if (!any) out += `\n${t('export.minutes.none')}\n`;
  return out;
}
