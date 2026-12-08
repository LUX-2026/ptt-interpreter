// 纪要导出（Markdown / 纯文本）：输出须与 crates/minutes/src/export.rs 的 `to_markdown_topics` /
// `to_plain_text_topics` 逐字一致（export.test.ts 与 Rust 单元测试读同一份 fixture
// `crates/minutes/tests/fixtures/minutes_export_topics.json`），这样前端复制/导出与后端 `minutes_export` 结果相同。
import { t } from '$lib/i18n';
import { KIND_ORDER, type MinuteTopic, type MinutesItem, type MinutesKind } from '$lib/minutes-panel/types';

// 导出文案语言（P3-v1-07-9）：标题/分组名走 i18n（v1 只有 zh-CN），`crates/minutes/src/export.rs` 的后端导出也写死中文标题，
// 两边一致即可；v1 不做导出多语言，切 UI 语言时需同时改前后端并更新 export.test.ts 的样例。
// 空白规则（P3-v1-07-6）：导出时把条目里所有空白折叠成单个空格（`oneLine`）；后端 `edit_item` 保存时只把控制字符换成空格、
// 并 trim/截断 200 字，不折叠连续空格——存的是用户原样，导出才折叠，所以两处规则故意不同。
const oneLine = (s: string) => s.split(/\s+/).filter(Boolean).join(' ');

/** 与 Rust `MERGED_TOPIC_TITLE` / 未归类标题一致的字面量（导出内容不随 UI 语言变）。 */
const UNTAGGED = '未归类';

export interface ExportOptions {
  /** 会议标题；空/缺省回退 `export.title.minutes`（会议纪要）。 */
  title?: string | null;
  /** 会中话题；空数组时保持 P0a 的扁平分组（旧行为）。 */
  topics?: readonly MinuteTopic[];
}

function groupTitle(kind: MinutesKind): string {
  return t(`minutes.kind.${kind}` as const);
}

function rows(items: readonly MinutesItem[], kind: MinutesKind): string[] {
  return items
    .filter((i) => i.kind === kind)
    .map((it) => {
      const line = oneLine(it.text);
      if (kind === 'todo') return `- [${it.state !== 'open' ? 'x' : ' '}] ${line}`;
      return `- ${line}`;
    });
}

/** 话题切分：话题按传入顺序（当前在前），空话题不出现；不属于任何话题的条目单独返回。 */
function split(items: readonly MinutesItem[], topics: readonly MinuteTopic[]) {
  const tagged = new Set<number>();
  const sections: { title: string; items: MinutesItem[] }[] = [];
  for (const t of topics) {
    for (const id of t.item_ids) tagged.add(id);
    const rows = items.filter((i) => t.item_ids.includes(i.id));
    if (rows.length > 0) sections.push({ title: oneLine(t.title), items: rows });
  }
  return { sections, loose: items.filter((i) => !tagged.has(i.id)) };
}

function heading(opts: ExportOptions): string {
  const title = opts.title ? oneLine(opts.title) : '';
  return title || t('export.title.minutes');
}

export function minutesToMarkdown(items: readonly MinutesItem[], opts: ExportOptions = {}): string {
  let out = `# ${heading(opts)}\n`;
  const topics = opts.topics ?? [];
  if (topics.length === 0) {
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
  const { sections, loose } = split(items, topics);
  let any = false;
  const write = (title: string, list: readonly MinutesItem[]) => {
    out += `\n## ${title}\n`;
    for (const kind of KIND_ORDER) {
      const r = rows(list, kind);
      if (r.length === 0) continue;
      out += `\n### ${groupTitle(kind)}\n\n${r.join('\n')}\n`;
    }
  };
  for (const s of sections) {
    write(s.title, s.items);
    any = true;
  }
  if (loose.length > 0) {
    write(UNTAGGED, loose);
    any = true;
  }
  if (!any) out += `\n${t('export.minutes.none')}\n`;
  return out;
}

export function minutesToText(items: readonly MinutesItem[], opts: ExportOptions = {}): string {
  let out = `${heading(opts)}\n`;
  const topics = opts.topics ?? [];
  if (topics.length === 0) {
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
  const { sections, loose } = split(items, topics);
  let any = false;
  const write = (title: string, list: readonly MinutesItem[]) => {
    out += `\n【${title}】\n`;
    for (const kind of KIND_ORDER) {
      const r = rows(list, kind);
      if (r.length === 0) continue;
      out += `\n〔${groupTitle(kind)}〕\n${r.join('\n')}\n`;
    }
  };
  for (const s of sections) {
    write(s.title, s.items);
    any = true;
  }
  if (loose.length > 0) {
    write(UNTAGGED, loose);
    any = true;
  }
  if (!any) out += `\n${t('export.minutes.none')}\n`;
  return out;
}
