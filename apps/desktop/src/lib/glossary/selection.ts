// 字幕选词加入术语表（票 22 / U-19）：把正文选区变成可加入的词条。
// 纯逻辑放在这里，DOM 只负责“选区在不在字幕正文里”；界面在 `windows/overlay/OverlayWindow.svelte`。
import { t } from '$lib/i18n';

/** 单条词条上限，与设置页/配置 schema 同一口径（`hotwords.error.too_long` 的 40 字）。 */
export const MAX_TERM_CHARS = 40;

/** 把拖选文字规整成一条词：换行与连续空白合并成一个空格，去首尾空白。 */
export function normalizeTerm(text: string): string {
  return text.replace(/\s+/g, ' ').trim();
}

/** 加入前的本地校验。`null` = 可以加入。 */
export type TermIssue = 'empty' | 'too_long' | null;

/** 与后端同一上限；超限在这里拦住，给界面一句白话，不发无效请求。 */
export function termIssue(term: string): TermIssue {
  if (term === '') return 'empty';
  if ([...term].length > MAX_TERM_CHARS) return 'too_long';
  return null;
}

/**
 * 字幕正文区域内的非空选区 → 词条；否则空串（不出现入口）。
 * 选区两端都要落在 `region` 内：跨区域选择最容易把标题/按钮文字也带进来。
 * 落在输入框/可编辑元素里的选区不算正文（编辑译文时不弹“加入热词”）。
 */
export function selectedTermIn(sel: Selection | null, region: Node | null | undefined): string {
  if (!region || !sel || sel.rangeCount === 0 || sel.isCollapsed) return '';
  const { anchorNode, focusNode } = sel;
  if (!anchorNode || !focusNode) return '';
  if (!region.contains(anchorNode) || !region.contains(focusNode)) return '';
  if (editable(anchorNode) || editable(focusNode)) return '';
  // 正文行内控件（「▶ 听」「未念 ▶」）不是词的一部分：整行拖选时把它们剔除，
  // 否则加入热词会带上控件文字。真实浏览器另有 `user-select: none`，这里兜住无样式引擎/测试环境。
  const frag = sel.getRangeAt(0).cloneContents();
  for (const el of frag.querySelectorAll('[data-no-select]')) el.remove();
  return normalizeTerm(frag.textContent ?? '');
}

function editable(n: Node): boolean {
  const el = n.nodeType === 1 ? (n as Element) : n.parentElement;
  return el !== null && el.closest('input, textarea, [contenteditable="true"], [contenteditable=""]') !== null;
}

/**
 * 加入失败的白话：满额走容量说明（与设置页同一后端拒绝点），其余保持原通用句。
 * 只解释后端结果，不在前端另做上限判断（票 59）。
 */
export function addToGlossaryErrorText(e: unknown): string {
  const dto = e as { dto?: { detail?: string }; detail?: string } | null;
  const detail = dto?.dto?.detail ?? dto?.detail;
  const key = typeof detail === 'string' ? detail.replace(/^rejected:/, '') : '';
  if (key === 'glossary_full') return t('glossary.selection.full');
  if (key === 'glossary_word') return t('glossary.selection.too_long');
  return t('glossary.selection.failed');
}

