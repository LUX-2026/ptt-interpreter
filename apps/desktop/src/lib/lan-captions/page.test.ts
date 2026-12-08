// @vitest-environment node
// 票 09：随包手机页面的真实脚本（非复刻）——用 JSDOM 执行 `src-tauri/assets/lan-captions/index.html`，
// 断言与字幕窗同源的口径：final 覆盖同一 utt、失败句标记、补译原位回填、同语种说明、纯文本防注入、200 行上限。
// @ts-expect-error jsdom 未随包提供类型声明（仅测试用）
import { JSDOM } from 'jsdom';
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it } from 'vitest';

// decodeURIComponent 解码非 ASCII 路径；worktree 路径含中文时 `.pathname` 会是 percent-encoded。
const HTML = readFileSync(
  decodeURIComponent(new URL('../../../src-tauri/assets/lan-captions/index.html', import.meta.url).pathname),
  'utf8',
);
const TOKEN = 'ab'.repeat(32);

type Listener = (ev: { data: string }) => void;

class FakeEventSource {
  static all: FakeEventSource[] = [];
  url: string;
  closed = false;
  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  private listeners = new Map<string, Listener>();

  constructor(url: string) {
    this.url = url;
    FakeEventSource.all.push(this);
  }

  addEventListener(name: string, cb: Listener): void {
    this.listeners.set(name, cb);
  }

  close(): void {
    this.closed = true;
  }

  open(): void {
    this.onopen?.();
  }

  fail(): void {
    this.onerror?.();
  }

  emit(name: string, data: unknown): void {
    this.listeners.get(name)?.({ data: JSON.stringify(data) });
  }
}

const DOMS: Array<{ window: { close(): void } }> = [];

function load(opts: { fetchStatus?: number; fetchReject?: boolean } = {}) {
  FakeEventSource.all = [];
  let fetchCalls = 0;
  const dom = new JSDOM(HTML, {
    url: `http://192.168.1.23:8765/?t=${TOKEN}`,
    runScripts: 'dangerously',
    beforeParse(window: Window & typeof globalThis & Record<string, unknown>) {
      window.EventSource = FakeEventSource as unknown as typeof EventSource;
      window.scrollTo = () => {};
      window.fetch = async () => {
        fetchCalls += 1;
        if (opts.fetchReject) throw new Error('offline');
        return { status: opts.fetchStatus ?? 200 } as Response;
      };
    },
  });
  DOMS.push(dom);
  const doc = dom.window.document;
  const es = () => FakeEventSource.all[FakeEventSource.all.length - 1] as FakeEventSource;
  const status = () => doc.getElementById('status-text')?.textContent ?? '';
  const rows = (): HTMLElement[] => Array.from(doc.querySelectorAll('[data-utt]') as NodeListOf<HTMLElement>);
  const row = (id: string): HTMLElement | null =>
    doc.querySelector(`[data-utt="${id}"]`) as HTMLElement | null;
  return { dom, doc, es, status, rows, row, fetchCalls: () => fetchCalls };
}

const final = (over: Record<string, unknown>) => ({
  chain: 'listen',
  speaker: 'spk1',
  speaker_uncertain: false,
  raw: '',
  translated: null,
  same_lang: false,
  ts: 1,
  ended_ago_ms: 0,
  engine: null,
  interrupted: false,
  ...over,
});

afterEach(() => {
  // 关掉页面里的 10 秒重试定时器与 JSDOM 窗口，避免测试进程悬挂。
  for (const es of FakeEventSource.all) es.close();
  for (const d of DOMS.splice(0)) d.window.close();
});

describe('手机页面（随包静态资源）', () => {
  it('只引两个真实事件流/健康检查，自包含且不消费草稿', () => {
    expect(HTML).not.toContain('http://');
    expect(HTML).not.toContain('https://');
    expect(HTML).not.toContain('innerHTML');
    expect(HTML).not.toContain('subtitle_draft');
    expect(HTML).toContain('subtitle_final');
    expect(HTML).toContain('subtitle_patch');
  });

  it('连接：正在连接… → 已连接（隐藏空态）；地址带页面令牌', () => {
    const { doc, es, status } = load();
    expect(status()).toBe('正在连接…');
    expect(doc.getElementById('empty')?.hidden).toBe(false);
    expect(es().url).toBe(`/events?t=${TOKEN}`);
    es().open();
    expect(status()).toBe('已连接');
    expect(doc.getElementById('empty')?.hidden).toBe(true);
  });

  it('旁听定稿失败 → 「这句没翻成」；补译 patch 原位回填，同一 utt 不新增行', () => {
    const { es, rows, row } = load();
    es().open();
    es().emit('subtitle_final', final({ utt_id: '1', raw: 'Hello there', translated: null }));
    const first = row('1');
    expect(first?.textContent).toContain('对方');
    expect(first?.textContent).toContain('Hello there');
    expect(first?.textContent).toContain('这句没翻成');

    es().emit('subtitle_patch', { utt_id: '1', field: 'translated', text: '你好', status: 'done' });
    expect(rows()).toHaveLength(1);
    expect(row('1')?.textContent).toContain('你好');
    expect(row('1')?.textContent).not.toContain('这句没翻成');

    // 同一 utt 的重复定稿就地更新，不重复追加。
    es().emit('subtitle_final', final({ utt_id: '1', raw: 'Hello there', translated: '你好呀' }));
    expect(rows()).toHaveLength(1);
    expect(row('1')?.textContent).toContain('你好呀');
  });

  it('逃生口定稿（translation_pending）显示「翻译中」；补译 patch 到达后切正文、不再待补', () => {
    const { es, rows, row } = load();
    es().open();
    es().emit(
      'subtitle_final',
      final({ utt_id: '1', raw: 'Hello there', translated: null, translation_pending: true }),
    );
    expect(row('1')?.textContent).toContain('对方');
    expect(row('1')?.textContent).toContain('Hello there');
    expect(row('1')?.textContent).toContain('翻译中');
    expect(row('1')?.textContent).not.toContain('这句没翻成');

    es().emit('subtitle_patch', { utt_id: '1', field: 'translated', text: '你好', status: 'done' });
    expect(rows()).toHaveLength(1);
    expect(row('1')?.textContent).toContain('你好');
    expect(row('1')?.textContent).not.toContain('翻译中');
    expect(row('1')?.textContent).not.toContain('这句没翻成');
  });

  it('逃生口句最终失败（patch status=failed）→「这句没翻成」、不再待补', () => {
    const { es, rows, row } = load();
    es().open();
    es().emit(
      'subtitle_final',
      final({ utt_id: '1', raw: 'Hello there', translated: null, translation_pending: true }),
    );
    expect(row('1')?.textContent).toContain('翻译中');

    es().emit('subtitle_patch', { utt_id: '1', field: 'translated', text: '', status: 'failed' });
    expect(rows()).toHaveLength(1);
    expect(row('1')?.textContent).toContain('这句没翻成');
    expect(row('1')?.textContent).not.toContain('翻译中');
  });

  it('明确失败（translation_pending=false）仍是「这句没翻成」', () => {
    const { es, row } = load();
    es().open();
    es().emit(
      'subtitle_final',
      final({ utt_id: '1', raw: 'Hello there', translated: null, translation_pending: false }),
    );
    expect(row('1')?.textContent).toContain('这句没翻成');
    expect(row('1')?.textContent).not.toContain('翻译中');
  });

  it('未知 utt 的 patch 忽略（不补造历史）', () => {
    const { es, rows } = load();
    es().open();
    es().emit('subtitle_patch', { utt_id: 'missing', field: 'translated', text: 'x', status: 'done' });
    expect(rows()).toHaveLength(0);
  });

  it('说话人晚到（AC-03）：speaker patch 只改称呼与不确定标记，原文/译文不动，空标签忽略', () => {
    const { es, rows, row } = load();
    es().open();
    es().emit('subtitle_final', final({ utt_id: 'ac3', raw: 'Hello', translated: '你好' }));
    expect(row('ac3')?.textContent).toContain('对方');
    expect(row('ac3')?.textContent).toContain('Hello');
    expect(row('ac3')?.textContent).toContain('你好');

    es().emit('subtitle_patch', {
      utt_id: 'ac3',
      field: 'speaker',
      text: 'Alice',
      speaker_uncertain: true,
    });
    expect(rows()).toHaveLength(1);
    expect(row('ac3')?.textContent).toContain('Alice ?');
    expect(row('ac3')?.textContent).toContain('Hello');
    expect(row('ac3')?.textContent).toContain('你好');

    // 空标签不得把已有称呼擦掉（实现不发空标签 patch，页面也须忽略）。
    es().emit('subtitle_patch', { utt_id: 'ac3', field: 'speaker', text: '  ' });
    expect(row('ac3')?.textContent).toContain('Alice ?');

    es().emit('subtitle_patch', {
      utt_id: 'ac3',
      field: 'speaker',
      text: 'spk7',
      speaker_uncertain: false,
    });
    expect(row('ac3')?.textContent).toContain('对方');
    expect(rows()).toHaveLength(1);
  });

  it('同语种：只上原文 + 固定说明，不显示译文行；发言链「我」+ 翻译中', () => {
    const { es, row } = load();
    es().open();
    es().emit('subtitle_final', final({ utt_id: 's', raw: '今天开会', translated: '今天开会', same_lang: true }));
    expect(row('s')?.textContent).toContain('今天开会');
    expect(row('s')?.textContent).toContain('这句话和你说的是同一种语言，不需要翻译');

    es().emit('subtitle_final', final({ utt_id: 'p', chain: 'speak', speaker: 'me', raw: '可以', translated: null }));
    expect(row('p')?.textContent).toContain('我');
    expect(row('p')?.textContent).toContain('翻译中');
  });

  it('系统翻译标记与称呼：spk 未达门槛写对方；unknown 写发言人 ?；不确定加 ?', () => {
    const { es, row } = load();
    es().open();
    es().emit(
      'subtitle_final',
      final({ utt_id: 'a', raw: 'Hi', translated: '你好', engine: 'system_mt' }),
    );
    expect(row('a')?.textContent).toContain('系统翻译');
    es().emit('subtitle_final', final({ utt_id: 'b', speaker: 'unknown', raw: 'Who', translated: '谁' }));
    expect(row('b')?.textContent).toContain('发言人 ?');
    es().emit(
      'subtitle_final',
      final({ utt_id: 'c', speaker: 'Alice', speaker_uncertain: true, raw: 'Hi Alice', translated: '你好' }),
    );
    expect(row('c')?.textContent).toContain('Alice ?');
  });

  it('文本只走文本节点：带标签的原文按字面显示，不生成元素', () => {
    const { dom, es, row } = load();
    es().open();
    const payload = '<img src=x onerror="window.__xss=1">';
    es().emit('subtitle_final', final({ utt_id: 'x', raw: payload, translated: payload }));
    expect(row('x')?.textContent).toContain(payload);
    expect(dom.window.document.querySelector('img')).toBeNull();
    expect((dom.window as unknown as { __xss?: number }).__xss).toBeUndefined();
  });

  it('DOM 最多保留最近 200 行，从顶部裁掉', () => {
    const { es, rows } = load();
    es().open();
    for (let i = 0; i < 205; i += 1) {
      es().emit('subtitle_final', final({ utt_id: String(i), raw: `line ${i}`, translated: `第 ${i} 句` }));
    }
    expect(rows()).toHaveLength(200);
    expect(rows()[0]?.getAttribute('data-utt')).toBe('5');
    expect(rows()[199]?.getAttribute('data-utt')).toBe('204');
  });

  it('连接中断 → 重连提示；重连探测 404 → 链接已失效（持续后台重试）', async () => {
    const { es, status } = load({ fetchStatus: 404 });
    es().open();
    es().fail();
    expect(status()).toBe('连接已断开，正在重连…');
    await new Promise((r) => setTimeout(r, 20));
    expect(status()).toBe('链接已失效，请让电脑上的人重新打开「同网络看字幕」。');
  });

  it('服务不可达（非 404）保持重连提示，不误报链接失效', async () => {
    const { es, status } = load({ fetchReject: true });
    es().open();
    es().fail();
    await new Promise((r) => setTimeout(r, 20));
    expect(status()).toBe('连接已断开，正在重连…');
  });
});

// 票 10：安全矩阵——标签、引号、脚本、超长、控制字符都只能作为文本出现；
// 不执行（无 __xss）、不新增元素、不破坏行结构；样式仍保证长串换行。
describe('手机页面 · 安全与注入（票 10）', () => {
  const DANGEROUS = 'script, img, iframe, svg, object, embed, link, style';
  // 页面自带合法的 <style>/<link rel=icon>/<script>；注入只可能出现在字幕列表 #feed 内。
  const DANGEROUS_IN_FEED = DANGEROUS.split(', ')
    .map((tag) => `#feed ${tag}`)
    .join(', ');
  type WindowWithProbe = Window & typeof globalThis & { __xss?: number };
  const win = (dom: { window: unknown }) => dom.window as WindowWithProbe;
  const assertNoInjection = (dom: { window: unknown }) => {
    expect(win(dom).document.querySelectorAll(DANGEROUS_IN_FEED)).toHaveLength(0);
    expect(win(dom).__xss).toBeUndefined();
  };

  const PAYLOADS = [
    '<script>window.__xss=1</script>',
    '"><img src=x onerror="window.__xss=2">',
    "' onmouseover='window.__xss=3",
    '<svg onload=window.__xss=4></svg>',
    '</p><iframe srcdoc="<script>window.__xss=5</script>">',
    '<style>body{display:none}</style>',
    'javascript:alert(1)',
    '&lt;b&gt;不是标签&lt;/b&gt;',
    'A'.repeat(20_000) + '<img src=x onerror=window.__xss=6>',
    '\u0000\u0001\u0007\u000b\u001b\t\r\n end',
    'line\u2028line\u2029line',
    'emoji 👩‍👩‍👧‍👦 🚀',
  ];

  it('原文/译文里的标签、引号、脚本、超长、控制字符按字面显示，不执行也不新增元素', () => {
    const { dom, es, rows, row } = load();
    es().open();
    PAYLOADS.forEach((payload, i) => {
      es().emit(
        'subtitle_final',
        final({ utt_id: `inj-${i}`, raw: payload, translated: payload }),
      );
      const el = row(`inj-${i}`);
      expect(el?.textContent).toContain(payload);
      expect(el?.querySelectorAll(DANGEROUS)).toHaveLength(0);
    });
    expect(rows()).toHaveLength(PAYLOADS.length);
    assertNoInjection(dom);
    expect(win(dom).__xss).toBeUndefined();
  });

  it('补译 patch 与称呼、utt_id 同样只做文本，不生成元素', () => {
    const { dom, es, row } = load();
    es().open();
    const speaker = '<img src=x onerror="window.__xss=7">';
    const utt = '<script>window.__xss=8</script>';
    es().emit(
      'subtitle_final',
      final({ utt_id: utt, speaker, raw: 'hello', translated: null }),
    );
    const el = row(utt);
    expect(el?.textContent).toContain(speaker);
    expect(el?.textContent).toContain('hello');
    assertNoInjection(dom);

    const patch = '<svg onload=window.__xss=9></svg>';
    es().emit('subtitle_patch', { utt_id: utt, field: 'translated', text: patch, status: 'done' });
    expect(el?.textContent).toContain(patch);
    expect(el?.querySelectorAll(DANGEROUS)).toHaveLength(0);
    expect(win(dom).__xss).toBeUndefined();
  });

  it('同语种固定说明不显示被注入的译文；超长文本仍是单个文本节点（布局不被拆碎）', () => {
    const { dom, es, row } = load();
    es().open();
    const payload = '<script>window.__xss=10</script>';
    es().emit(
      'subtitle_final',
      final({ utt_id: 'same', raw: '今天开会', translated: payload, same_lang: true }),
    );
    const same = row('same');
    expect(same?.textContent).toContain('这句话和你说的是同一种语言，不需要翻译');
    expect(same?.textContent).not.toContain(payload);
    assertNoInjection(dom);

    const long = 'x'.repeat(20_000);
    es().emit('subtitle_final', final({ utt_id: 'long', raw: long, translated: long }));
    const el = row('long');
    const raw = el?.querySelector('p.raw') as HTMLElement | null;
    expect(raw?.childNodes).toHaveLength(1);
    expect(raw?.firstChild?.nodeType).toBe(dom.window.Node.TEXT_NODE);
    expect(raw?.textContent).toBe(long);
    expect(el?.querySelectorAll(DANGEROUS)).toHaveLength(0);
  });

  it('页面源码不使用 HTML 拼接/执行类 sink，长串样式允许任意断行', () => {
    for (const sink of [
      'innerHTML',
      'outerHTML',
      'insertAdjacentHTML',
      'document.write',
      'eval(',
      'new Function',
      'javascript:',
    ]) {
      expect(HTML).not.toContain(sink);
    }
    expect(HTML).toContain('overflow-wrap: anywhere');
    expect(HTML).toContain('white-space: pre-wrap');
    expect(HTML).toContain('max-width: 640px');
  });
});
