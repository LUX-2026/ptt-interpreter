// 设置搜索（票 08 → 票 74 → 票 16 → 票 24）：覆盖默认单页三组与高级设置六分区
// （云端实时 / 本机服务 / 会话记忆 / 字幕与识别 / 快捷键 / 通用）。
// 索引不手写：启动时读取 settings/**/*.svelte 源码，从每个 `SettingRow` 的 testid/path/title 自动生成；
// 动态行（keys 的临时键、more 的二级页入口）用源码里的数据表补出；
// `KEYWORDS` 只补同义词与厂商名，不承担“行清单”职责。
// 旧 6 标签文件仍在仓库里等待「迁移 / 源层不做 / 待裁定」收口（票 16），但不再挂载：`tabFor` 返回 null，
// 这些行不进索引，避免搜索给出点不到的死链。
import zh from '$lib/i18n/zh-CN.json';
import type { SettingsTab } from '$lib/quick/navigation';

export type SearchTab = SettingsTab | 'simple';

export interface SearchEntry {
  /** 结果标题（显示用，中文）。 */
  label: string;
  /** 定位目标：设置行的 data-testid；`route` 优先于它。 */
  target?: string;
  /** 不在当前页时的真实路由（点下去切页，不是死链）。 */
  route?: string;
  /** 目标只在某服务商下渲染：命中前先把 provider 切过去。 */
  provider?: 'gemini' | 'doubao';
  /** 目标在折叠组里：命中前先展开该分区（Fold/RareFold 的 testid）。 */
  expand?: string;
  /** 多层折叠（如高级设置云端分区里再套高级链路）：由外到内依次展开。 */
  expandChain?: string[];
  /** 所在标签；`simple` = 简单设置单页。 */
  tab: SearchTab;
  /** 命中关键词：中文界面词、英文词、服务商名、所在标签名。 */
  keywords: string[];
}

const MESSAGES = zh as Record<string, string>;
const msg = (key: string): string => MESSAGES[key] ?? key;

const TAB_KEYWORDS: Record<SearchTab, string[]> = {
  simple: ['设置', '简单', '默认'],
  adv: ['高级', '高级设置', 'advanced', '云端', '本机', '会话', '记忆', '快捷键', '字幕', '通用', '备份'],
};

/** 只补同义词/厂商名；行本身由源码自动生成或 `BASE_ENTRIES` 手工登记。 */
const KEYWORDS: Record<string, string[]> = {
  'set-lang-methods': ['方案', 'scheme', '翻译方式', '方式', 'method'],
  'set-lang-config-local': ['文字翻译', '翻译来源', '引擎', '兜底', '失败策略'],
  'set-lang-config-text': ['地址', 'url', '模型', '失败策略', '兜底', '测试连接'],
  'set-lang-config-cloud': ['凭据', '认证'],
  'set-keys-temp': ['临时键', '确认', '发送', '丢弃', '重译'],
  'set-subtitle-font-size': ['字号', '字体大小', 'font'],
  'set-subtitle-bar-font': ['字号', '字幕条', '顶部', 'font'],
  'set-subtitle-raw-size': ['字号', '原文', 'font'],
  'set-voice-speed': ['语速', '速度', 'speed'],
  'set-voice-dbfs': ['音量', '响度', '分贝', 'dbfs', 'volume'],
  'set-voice-catchup-rate': ['追赶', '倍速', 'catchup'],
  'set-adv-memory-ctx': ['上下文', '前几句', 'context'],
  'set-cloud-model': ['模型', 'model'],
  'set-cloud-voice': ['音色', 'voice', '克隆', '复刻', '豆包', 'Doubao'],
  'set-cloud-doubao-accesskey': ['Access Key', 'accesskey', '密钥', '豆包', 'Doubao'],
  'set-cloud-fallback': ['断线', '回本地', 'fallback', '降级'],
};

const BASE_ENTRIES: readonly SearchEntry[] = [
  { label: '语言与翻译', target: 'settings-group-language', tab: 'simple', keywords: ['语言', '翻译', 'language', 'translation'] },
  { label: '我说', target: 'set-lang-mine', tab: 'simple', keywords: ['我说', 'mine', '语言'] },
  { label: '对方说', target: 'set-lang-peer', tab: 'simple', keywords: ['对方说', 'peer', '自动识别'] },
  { label: '翻译方式', target: 'set-lang-methods', tab: 'simple', keywords: ['翻译方式', '方式', 'method', '纯本地', '云端文字', '云端音到音', 'scheme'] },
  { label: '纯本地配置', target: 'set-lang-config-local', tab: 'simple', keywords: ['纯本地', '本机', '服务商', 'provider', 'Ollama', 'LM Studio', '系统翻译', '模型'] },
  { label: '云端文字配置', target: 'set-lang-config-text', tab: 'simple', keywords: ['云端文字', '服务商', 'provider', 'key', 'api key', '密钥', '凭据', 'OpenAI', 'DeepSeek', '模型', '测试连接'] },
  { label: '云端音到音配置', target: 'set-lang-config-cloud', tab: 'simple', keywords: ['云端音到音', '音到音', 's2s', 'Gemini', '豆包', 'Doubao', 'ADC', 'key', '密钥', '凭据'] },
  { label: '云端实时', target: 'set-cloud-provider', tab: 'adv', expandChain: ['set-adv-link-cloud'], keywords: ['云端', 'cloud', '实时', '方案', '本地', 'scheme', 'local', 'Gemini', '豆包', 'Doubao', '服务商'] },
  { label: 'Gemini 认证', target: 'set-cloud-auth', tab: 'adv', expandChain: ['set-adv-link-cloud'], keywords: ['Gemini', 'ADC', '认证', '登录', 'API Key', '谷歌'] },
  { label: 'Gemini 项目与区域', target: 'set-cloud-project', provider: 'gemini', tab: 'adv', expandChain: ['set-adv-link-cloud'], keywords: ['Gemini', '项目', 'project', '区域', 'location'] },
  { label: '豆包 Key', target: 'set-cloud-doubao-key', provider: 'doubao', tab: 'adv', expandChain: ['set-adv-link-cloud'], keywords: ['豆包', 'Doubao', 'key', '火山'] },
  { label: '豆包 Access Key', target: 'set-cloud-doubao-accesskey', provider: 'doubao', tab: 'adv', expandChain: ['set-adv-link-cloud'], keywords: ['豆包', 'Doubao', 'Access Key', '密钥'] },
  { label: '音色', target: 'set-cloud-voice', provider: 'doubao', tab: 'adv', expandChain: ['set-adv-link-cloud'], keywords: ['音色', 'voice', '克隆', '复刻', '豆包', 'Doubao'] },
  { label: '高级链路参数', target: 'set-cloud-keepalive', provider: 'gemini', expandChain: ['set-adv-link-cloud', 'set-cloud-advanced'], tab: 'adv', keywords: ['高级', 'advanced', 'keepalive', '模式', 'mode'] },
  { label: '能力矩阵', target: 'capability-matrix', tab: 'adv', expandChain: ['set-adv-link-cloud'], keywords: ['能力', 'capability', '矩阵', 'matrix', '译音', '双路', '热词', '说话人', '断线重连', '音色', 'Gemini', '豆包', 'Doubao'] },
  { label: '词表投递预览', target: 'glossary-projection', tab: 'adv', expandChain: ['set-adv-link-cloud'], keywords: ['词表', '术语', 'glossary', '热词', '常被听成', '会话背景', 'Gemini', '豆包', 'Doubao'] },
  { label: '说话方式', target: 'settings-group-speak', tab: 'simple', keywords: ['说话', 'speak', '发言方式', '按住说话', '一直说'] },
  { label: '本机服务', target: 'set-adv-local', tab: 'adv', keywords: ['本机', 'local', 'Ollama', 'LM Studio', '模型', '内存', '能力'] },
  { label: '会话记忆', target: 'set-adv-memory', tab: 'adv', keywords: ['会话', '记忆', '背景', '上下文', '纪要'] },
  { label: '备份与恢复', target: 'backup-panel', tab: 'adv', expandChain: ['set-adv-general'], keywords: ['备份', '恢复', '导出', '导入', '推荐设置'] },
  { label: '字幕显示', target: 'set-subtitle-font-size', tab: 'adv', expandChain: ['set-adv-subtitle'], keywords: ['字幕', 'subtitle', '显示', '字号', '颜色', '行数', '预览'] },
  { label: '更多', target: 'settings-group-more', tab: 'simple', keywords: ['更多', 'more', '术语表', '快捷键', '关于', '麦克风'] },
  // 行名由开/关态动态派生（`LanCaptionsSettingsRow`），自动索引读不到标题，这里显式登记（P2-5）。
  {
    label: msg('lan.title.open'),
    target: 'set-more-lan',
    tab: 'simple',
    keywords: [msg('lan.title.open'), msg('lan.title.close'), '同网络', '字幕', '手机', '扫码', '局域网', 'lan'],
  },
];

const WHITESPACE = /\s+/;

/** 只在某一个云端服务商下渲染的行：命中前先把 provider 切过去（自动索引按 testid 补齐）。 */
const PROVIDER_TARGETS: Record<string, 'gemini' | 'doubao'> = {
  'set-cloud-auth': 'gemini',
  'set-cloud-key': 'gemini',
  'set-cloud-project': 'gemini',
  'set-cloud-location': 'gemini',
  'set-cloud-model': 'gemini',
  'set-cloud-keepalive': 'gemini',
  'set-cloud-mode': 'gemini',
  'set-cloud-doubao-key': 'doubao',
  'set-cloud-doubao-appkey': 'doubao',
  'set-cloud-doubao-accesskey': 'doubao',
  'set-cloud-voice': 'doubao',
};

/**
 * 不常驻渲染、也没有可切过去的入口的行：不入索引（避免死链）。
 * `set-cloud-key` 只在 `auth=api_key` 时出现；搜索「API Key」落到常驻的「Gemini 认证」行。
 * `set-lang-sysmt-status` 只在服务商选「系统翻译」后出现；搜索无法替用户切到该系统服务商。
 */
const HIDDEN_TARGETS: ReadonlySet<string> = new Set(['set-cloud-key', 'set-lang-sysmt-status']);

interface TagHit {
  attrs: string;
  start: number;
  end: number;
}

/** 扫出 `<Tag ...>` 的属性区（跳过引号与 `{}` 里的 `>`，够处理 `onclick={() => …}`）。 */
function scanTags(src: string, tag: string): TagHit[] {
  const out: TagHit[] = [];
  const open = new RegExp(`<${tag}\\b`, 'g');
  let m: RegExpExecArray | null;
  while ((m = open.exec(src)) !== null) {
    let i = open.lastIndex;
    let depth = 0;
    let quote = '';
    for (; i < src.length; i += 1) {
      const c = src[i] as string;
      if (quote !== '') {
        if (c === quote && src[i - 1] !== '\\') quote = '';
        continue;
      }
      if (c === '"' || c === "'" || c === '`') {
        quote = c;
        continue;
      }
      if (c === '{') {
        depth += 1;
        continue;
      }
      if (c === '}') {
        depth = Math.max(0, depth - 1);
        continue;
      }
      if (c === '>' && depth === 0) break;
    }
    out.push({ attrs: src.slice(open.lastIndex, i), start: m.index, end: i });
    open.lastIndex = i;
  }
  return out;
}

function attr(attrs: string, name: string): string | null {
  const quoted = attrs.match(new RegExp(`\\b${name}\\s*=\\s*"([^"]*)"`));
  if (quoted?.[1] !== undefined) return quoted[1];
  const tpl = attrs.match(new RegExp(`\\b${name}\\s*=\\s*\\{\\s*\`([^\`$]*)\`\\s*\\}`));
  if (tpl?.[1] !== undefined) return tpl[1];
  return null;
}

function titleOf(attrs: string): string | null {
  const literal = attr(attrs, 'title');
  if (literal !== null && !attrs.includes(`title={t(`)) return literal;
  const key =
    attrs.match(/\btitle\s*=\s*\{\s*t\(\s*'([^']+)'\s*\)\s*\}/)?.[1] ??
    attrs.match(/\btitle\s*=\s*\{\s*t\(\s*"([^"]+)"\s*\)\s*\}/)?.[1];
  return key ? msg(key) : null;
}

function descriptionOf(attrs: string): string | null {
  const key =
    attrs.match(/\bdescription\s*=\s*\{\s*t\(\s*'([^']+)'\s*\)\s*\}/)?.[1] ??
    attrs.match(/\bdescription\s*=\s*\{\s*t\(\s*"([^"]+)"\s*\)\s*\}/)?.[1];
  return key ? msg(key) : null;
}

function tabFor(file: string): SearchTab | null {
  // D3 / 票 16 / 票 24：云端技术项、快捷键、字幕与识别、本机服务、会话记忆、通用都在高级设置。
  if (file.includes('/page/CloudGroup.svelte') || file.includes('/page/CapabilityMatrix.svelte') || file.includes('/page/GlossaryProjection.svelte')) return 'adv';
  if (file.includes('/page/')) return 'simple';
  if (file.includes('/tabs/keys/') || file.includes('/tabs/subtitle/') || file.includes('/tabs/adv/')) return 'adv';
  // 旧 translate / voice / adv 标签未挂载：其行留在源码里等收口裁定，但不进索引（无死链）。
  return null;
}

interface FoldHit extends TagHit {
  testid: string;
  tag: string;
}

function foldRanges(src: string): FoldHit[] {
  const out: FoldHit[] = [];
  for (const tag of ['Fold', 'RareFold'] as const) {
    for (const hit of scanTags(src, tag)) {
      const testid = attr(hit.attrs, 'testid') ?? (attr(hit.attrs, 'secKey') ? `set-adv-${attr(hit.attrs, 'secKey')}` : '');
      if (testid === '') continue;
      const close = src.indexOf(`</${tag}>`, hit.end);
      out.push({ ...hit, testid, tag, end: close === -1 ? src.length : close });
    }
  }
  return out;
}

function enclosingFold(folds: FoldHit[], start: number): string | undefined {
  let best: FoldHit | undefined;
  for (const f of folds) {
    if (f.start < start && start < f.end && (!best || f.start > best.start)) best = f;
  }
  return best?.testid;
}

function tokens(value: string): string[] {
  const pathBits = value.split(/[.,/]/).flatMap((s) => s.split('-'));
  return pathBits.filter((s) => s.length > 0 && s !== 'set' && s !== 'true' && s !== 'false');
}

function makeEntry(input: {
  label: string;
  target?: string;
  route?: string;
  tab: SearchTab;
  path?: string;
  expand?: string;
  expandChain?: string[];
  extra?: string[];
}): SearchEntry | null {
  const target = input.target?.trim();
  const route = input.route?.trim();
  if (!target && !route) return null;
  const label = input.label.trim();
  const provider = target ? PROVIDER_TARGETS[target] : undefined;
  const aliases = [
    ...(target ? (KEYWORDS[target] ?? []) : []),
    ...(TAB_KEYWORDS[input.tab] ?? []),
  ];
  const keywords = [
    ...aliases,
    ...tokens(label),
    ...tokens(input.path ?? ''),
    ...tokens(target ?? ''),
    ...(input.extra ?? []),
  ];
  const expandChain = input.expandChain?.filter((s) => s !== '');
  return {
    label,
    ...(target ? { target } : {}),
    ...(route ? { route } : {}),
    ...(provider ? { provider } : {}),
    tab: input.tab,
    expand: input.expand ?? expandChain?.at(-1),
    ...(expandChain && expandChain.length > 0 ? { expandChain } : {}),
    keywords: [...new Set(keywords.filter((k) => k !== ''))],
  };
}

function autoEntries(): SearchEntry[] {
  const sources = import.meta.glob('./**/*.svelte', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;
  const out: SearchEntry[] = [];

  for (const [file, src] of Object.entries(sources)) {
    const tab = tabFor(file);
    if (tab === null) continue;
    const folds = foldRanges(src);
    const cloudFile = file.includes('/page/CloudGroup.svelte') || file.includes('/page/CapabilityMatrix.svelte') || file.includes('/page/GlossaryProjection.svelte');
    /** 挂载位置决定要先展开哪一层：云端分区默认折叠；其余分区默认展开，但搜索仍可重新展开被手动收起的分区。 */
    const outer = cloudFile
      ? 'set-adv-link-cloud'
      : file.includes('/tabs/keys/')
        ? 'set-adv-keys'
        : file.includes('/tabs/subtitle/')
          ? 'set-adv-subtitle'
          : file.includes('/tabs/adv/LocalServiceSection')
            ? 'set-adv-local'
            : file.includes('/tabs/adv/SessionMemorySection')
              ? 'set-adv-memory'
              : file.includes('/tabs/adv/GeneralSection')
                ? 'set-adv-general'
                : undefined;
    const chain = (inner?: string | undefined) => {
      const list = [outer, inner].filter((s): s is string => typeof s === 'string' && s !== '');
      return list.length > 0 ? [...new Set(list)] : undefined;
    };

    for (const hit of scanTags(src, 'SettingRow')) {
      const label = titleOf(hit.attrs);
      if (!label) continue;
      const target = attr(hit.attrs, 'testid');
      if (!target || HIDDEN_TARGETS.has(target)) continue;
      const path = attr(hit.attrs, 'path') ?? undefined;
      const entry = makeEntry({
        label,
        target,
        tab,
        path,
        expandChain: chain(enclosingFold(folds, hit.start)),
        extra: [descriptionOf(hit.attrs) ?? ''],
      });
      if (entry) out.push(entry);
    }

    // adv：numRow(...) 动态生成的行
    const numRow = /numRow\(\s*'([^']+)'\s*,\s*'([^']+)'\s*,\s*t\('([^']+)'\)\s*,\s*t\('([^']+)'\)/g;
    for (const m of src.matchAll(numRow)) {
      const entry = makeEntry({
        label: msg(m[3] as string),
        target: m[1],
        path: m[2],
        tab,
        expand: enclosingFold(folds, m.index ?? 0),
        extra: [msg(m[4] as string)],
      });
      if (entry) out.push(entry);
    }

    // keys：临时键（`{ id, label }` 表）。表在脚本里，位置早于 Fold，取不到包围折叠：
    // 显式把「临时键」折叠放进展开链，搜索命中才能真的滚到目标。
    for (const m of src.matchAll(/\bid:\s*'([^']+)'\s*,\s*label:\s*t\('([^']+)'\)/g)) {
      const entry = makeEntry({
        label: msg(m[2] as string),
        target: `set-keys-temp-${m[1]}`,
        tab,
        expandChain: chain(file.includes('/tabs/keys/') ? 'set-keys-temp' : undefined),
        extra: ['临时键'],
      });
      if (entry) out.push(entry);
    }

    // simple · 更多：二级页入口（`{ id, title, route }` 表）
    for (const m of src.matchAll(/\bid:\s*'([^']+)'\s*,\s*title:\s*'([^']+)'\s*,\s*route:\s*'([^']+)'/g)) {
      const entry = makeEntry({
        label: msg(m[2] as string),
        route: m[3],
        tab,
        extra: ['二级页', m[1] as string],
      });
      if (entry) out.push(entry);
    }

    // adv · 能力项：PERF_ROW 与 perfLabel 两张表拼出标题与落地行
    const rowBlock = src.match(/PERF_ROW\s*=\s*\{([\s\S]*?)\}\s*as const/)?.[1];
    const labelBlock = src.match(/perfLabel\s*=\s*\{([\s\S]*?)\}\s*as const/)?.[1];
    if (rowBlock && labelBlock) {
      const labels = new Map<string, string>();
      for (const m of labelBlock.matchAll(/(\w+):\s*t\('([^']+)'\)/g)) labels.set(m[1] as string, msg(m[2] as string));
      for (const m of rowBlock.matchAll(/(\w+):\s*'([^']+)'/g)) {
        const label = labels.get(m[1] as string);
        if (!label) continue;
        const entry = makeEntry({
          label,
          target: m[2],
          tab,
          expand: enclosingFold(folds, m.index ?? 0) ?? 'set-adv-local',
          extra: ['能力'],
        });
        if (entry) out.push(entry);
      }
    }
  }
  return out;
}

function buildIndex(): SearchEntry[] {
  const byKey = new Map<string, SearchEntry>();
  const add = (e: SearchEntry) => {
    const key = e.route ? `route:${e.route}` : `target:${e.target}`;
    if (!byKey.has(key)) byKey.set(key, e);
  };
  // `KEYWORDS` 按 target 补同义词：自动索引的行与手工登记的 `BASE_ENTRIES` 共用同一张表。
  const withAliases = (e: SearchEntry): SearchEntry => {
    const aliases = e.target ? (KEYWORDS[e.target] ?? []) : [];
    if (aliases.length === 0) return e;
    return { ...e, keywords: [...new Set([...aliases, ...e.keywords])] };
  };
  for (const e of BASE_ENTRIES) add(withAliases(e));
  for (const e of autoEntries()) add(e);
  return [...byKey.values()];
}

export const SEARCH_INDEX: readonly SearchEntry[] = buildIndex();

/** 空格分隔的多词 AND 匹配；空查询返回空。大小写不敏感。 */
export function searchSettings(query: string, index: readonly SearchEntry[] = SEARCH_INDEX): SearchEntry[] {
  const q = query.trim().toLowerCase();
  if (q === '') return [];
  const terms = q.split(WHITESPACE);
  return index.filter((e) => {
    const hay = [e.label, ...e.keywords].join(' ').toLowerCase();
    return terms.every((t) => hay.includes(t));
  });
}
