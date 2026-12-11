// ?mock=1 演示数据模式（N-190 候选②）：仅 dev 构建、且不在 Tauri 壳内时，用假的 __TAURI_INTERNALS__ 回放演示数据，
// 让五个窗口能在 localhost 浏览器里渲染（视觉对照/截图用）。生产构建里 mount.ts 的动态 import 被 DEV 判断剪掉。
// 只读演示：写命令只改内存；未知命令一律返回 not_ready（各页面本来就会优雅降级）。
// 用法：http://localhost:1420/src/windows/<main|overlay|wizard|panel>/index.html?mock=1&st=<场景>
// 场景 st：listening（默认）| idle | speaking | playing | stopped | paused | muted | lag | noai | waiting（译文等待）| away（人不在自动停记录）
import { buildConfig } from './config';
import { handlers, type Scenario } from './commands';
import { t } from '$lib/i18n';

type Handler = (args: Record<string, unknown>) => unknown;

interface Listener {
  event: string;
  cb: number;
}

const w = window as unknown as Record<string, unknown>;

export function isMockRequested(): boolean {
  try {
    return import.meta.env.DEV && new URLSearchParams(location.search).get('mock') === '1' && !('__TAURI_INTERNALS__' in w);
  } catch {
    return false;
  }
}

let nextCb = 1;
let nextListener = 1;
const listeners = new Map<number, Listener>();
let seq = 1;

function dispatch(event: string, payload: unknown) {
  for (const [id, l] of listeners) {
    if (l.event !== event) continue;
    const fn = w[`_${l.cb}`] as ((e: unknown) => void) | undefined;
    fn?.({ event, id, payload });
  }
}

/** 后端事件信封（spec/ipc.md 通用规则）。 */
export function emit(event: string, chain: 'listen' | 'speak' | 'sys', data: unknown) {
  dispatch(event, { seq: seq++, chain, gen: 0, ts: Date.now(), type: event, data });
}

function windowLabel(): string {
  const m = location.pathname.match(/windows\/([a-z_]+)\//);
  return m?.[1] ?? 'main';
}

function scenario(): Scenario {
  const s = new URLSearchParams(location.search).get('st');
  const ok: Scenario[] = [
    'listening',
    'idle',
    'speaking',
    'playing',
    'stopped',
    'paused',
    'muted',
    'lag',
    'noai',
    'waiting',
    'away',
    'recovery',
    'recovery_off',
    'quit',
    'runoff',
    // 审核修复截图场景（2026-11-19）：字幕窗固定区失败态。
    'failed',
    'failed_noretry',
    'failed_edited',
    // N-1128 截图场景：一直说路送麦失败，事实带失败句（原文+译文成组）。
    'mic_failed',
    // 票 05 截图场景：应用麦克风事实整块读不到。
    'mic_unreadable',
  ];
  if ((ok as string[]).includes(s ?? '')) return s as Scenario;
  // P2-20：设置页默认不模拟「会话进行中」——否则同一屏既有「可以开会了」又有「会话进行中」，像自相矛盾。
  // 要看会中锁定 / 热切说明，显式加 `?st=listening`。真机未覆盖（仅演示数据口径修正）。
  if (location.pathname.includes('/main/') && /^#\/settings/.test(location.hash)) return 'idle';
  return 'listening';
}

export function installMock(): void {
  const sc = scenario();
  const config = buildConfig();
  const q = new URLSearchParams(location.search);
  // 主窗口演示默认当作引导已走完（正常首屏）；`?wiz=1..4` 时 handlers() 会改成未完成，用来看「继续设置」入口。
  if (location.pathname.includes('/main/') && !q.get('wiz')) {
    config.onboarding = { ...(config.onboarding as Record<string, unknown>), done: true };
    // 主窗口默认首页演示已配好翻译 Key，保证顶部「可以开会了」与翻译服务行「正常 · 能用了 / 现在用：deepseek-chat」一致；
    // 引导/明确无 AI（?wiz= / ?st=noai / ?ai=0 / ?later=1）保持无 Key，走各自真实缺口态。
    if (sc !== 'noai' && q.get('later') !== '1' && q.get('ai') !== '0') {
      const llm = config.llm as Record<string, unknown> | undefined;
      const backends = llm?.backends as Record<string, Record<string, unknown>> | undefined;
      if (backends?.deepseek) backends.deepseek.api_key = '********';
      // 演示「已配好」与真值同源：只注入 Key 而 scheme 仍是纯本地（本机主后端为空）会被判未配置；
      // 让两个方向都走云端文字（primary=deepseek），顶部「可以开会了」与设置页状态点才说得通。
      const link = (config.link as Record<string, unknown> | undefined) ?? {};
      config.link = {
        ...link,
        listen: { ...((link.listen as Record<string, unknown> | undefined) ?? {}), scheme: 'text' },
        speak: { ...((link.speak as Record<string, unknown> | undefined) ?? {}), scheme: 'text' },
      };
    }
  }
  // 快捷面板 L3-01：对方说默认「自动识别」（文案 §四）；只在面板演示里改，不影响其它窗口。
  if (location.pathname.includes('/panel/')) {
    config.lang = { ...(config.lang as Record<string, unknown>), peer: 'auto' };
  }
  // 恢复行「运行保持关闭」截图态：运行总开关关着，恢复行才写原因（GC-2）。
  if (sc === 'recovery_off') {
    config.run = { ...(config.run as Record<string, unknown>), enabled: false };
  }
  // P2-2 截图：`?run=off` 让运行总开关关着，与「运行已关闭 · 打开面板 › 运行」一行提示同屏一致。
  if (new URLSearchParams(location.search).get('run') === 'off') {
    config.run = { ...(config.run as Record<string, unknown>), enabled: false };
  }
  // N-1155 声音两槽截图：`?voice=zh|zh_all|en|missing|downloading|melo_missing`。
  // missing / downloading 让中文槽选中未下载的 Kokoro（46 磁性女声），行上如实显示系统声音。
  // melo_missing 让中文槽保持默认 Melo，由 models_status 报 tts_melo 缺失，行上显示系统声音 + 去下载。
  const voiceShot = new URLSearchParams(location.search).get('voice');
  if (voiceShot) {
    const voice = { ...(config.voice as Record<string, unknown>) };
    if (voiceShot === 'missing' || voiceShot === 'downloading') {
      voice.zh_engine = 'kokoro';
      voice.zh_kokoro_voice = '46';
    }
    if (voiceShot === 'melo_missing') voice.zh_engine = 'melo';
    config.voice = voice;
  }
  // N-1164 截图：`?sp=off|hold|auto` 指定发言方式三态的选中项。
  const spShot = new URLSearchParams(location.search).get('sp');
  if (spShot === 'off' || spShot === 'hold' || spShot === 'auto') {
    config.speak = { ...(config.speak as Record<string, unknown>), mode: spShot };
  }
  // N-1177 截图：`?trmode=primary_fallback` 让翻译方式进入主备模式（同屏任务组），确认只剩一处翻译方式控件。
  const trmodeShot = new URLSearchParams(location.search).get('trmode');
  if (trmodeShot === 'cloud' || trmodeShot === 'local' || trmodeShot === 'primary_fallback') {
    const llm = config.llm as Record<string, unknown>;
    const tasks = (llm.tasks as Record<string, Record<string, unknown>>) ?? {};
    tasks.translate = { ...(tasks.translate ?? {}), mode: trmodeShot };
    llm.tasks = tasks;
  }
  // 票 29 截图：`?llmroute=mixed|mixed_blocked` 让文字翻译进入「本机主 + 云端备」；
  // mixed 允许云端兜底（文字可能出网），mixed_blocked 打开 never_cloud_fallback（不联网）。
  const llmrouteShot = new URLSearchParams(location.search).get('llmroute');
  if (llmrouteShot === 'mixed' || llmrouteShot === 'mixed_blocked') {
    const llm = config.llm as Record<string, unknown>;
    const backends = (llm.backends as Record<string, Record<string, unknown>>) ?? {};
    backends.ollama = { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' };
    backends.deepseek = { ...(backends.deepseek ?? { kind: 'deepseek', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat' }), api_key: '********' };
    llm.backends = backends;
    llm.tasks = {
      ...(llm.tasks as Record<string, unknown>),
      translate: { mode: 'primary_fallback', primary: 'ollama', fallback: 'deepseek' },
    };
    if (llmrouteShot === 'mixed_blocked') llm.never_cloud_fallback = true;
  }
  // N-1185 截图：`?savedvals=1` 模拟旧配置 / 已拔设备——语言与设备保存值不在当前可选列表里，下拉仍要显示该值而不是空白。
  if (new URLSearchParams(location.search).get('savedvals') === '1') {
    config.lang = { ...(config.lang as Record<string, unknown>), mine: 'ja', peer: 'de' };
    config.devices = {
      ...(config.devices as Record<string, unknown>),
      mic: '已拔掉的 USB 麦克风',
      tts_out: '已拔掉的显示器音箱',
    };
  }
  // 票 A4 截图：`?ls=room|both` 让听源进入 room/both（房间麦取演示输入 airpods-mic）；
  // `&lsmic=unset` 看「还没选」+「只听电脑声音」，`&lsmic=missing` 看已选设备不在（不可用）。
  const lsShot = new URLSearchParams(location.search).get('ls');
  if (lsShot === 'room' || lsShot === 'both') {
    const lsMic = new URLSearchParams(location.search).get('lsmic');
    const roomMic = lsMic === 'unset' ? null : lsMic === 'missing' ? 'gone-mic' : 'airpods-mic';
    const link = (config.link as Record<string, unknown> | undefined) ?? {};
    config.link = {
      ...link,
      listen: { ...((link.listen as Record<string, unknown> | undefined) ?? {}), source: lsShot, room_mic: roomMic },
    };
  }
  // 票 A6 截图：`?apps=selected` 预选 Zoom；`?apps=quiet` 预选一个当前没在出声的应用（置顶「已选」组）。
  const appsShot = new URLSearchParams(location.search).get('apps');
  if (appsShot === 'selected' || appsShot === 'quiet') {
    const link = (config.link as Record<string, unknown> | undefined) ?? {};
    config.link = {
      ...link,
      listen: {
        ...((link.listen as Record<string, unknown> | undefined) ?? {}),
        apps: appsShot === 'quiet' ? ['com.example.podcast'] : ['us.zoom.xos'],
      },
    };
  }
  // N-1187 截图：`?lout=subtitle|both|voice` 指定听译文落地值（旧三态映射到两个独立布尔）。
  const loutShot = new URLSearchParams(location.search).get('lout');
  if (loutShot === 'subtitle' || loutShot === 'both' || loutShot === 'voice') {
    config.listen = {
      ...(config.listen as Record<string, unknown>),
      enabled: loutShot !== 'voice',
      voice: loutShot !== 'subtitle',
    };
  } else if (
    location.pathname.includes('/overlay/') &&
    (sc === 'listening' ||
      sc === 'lag' ||
      sc === 'noai' ||
      sc === 'muted' ||
      sc === 'speaking' ||
      sc === 'playing' ||
      sc === 'waiting' ||
      sc === 'failed')
  ) {
    // 字幕窗演示正在出句的场景：让 listen.enabled 与演示句/状态位保持同一真值，避免「没在听」与滚动字幕矛盾。
    config.listen = { ...(config.listen as Record<string, unknown>), enabled: true };
  }
  const table = handlers(sc, config, emit);
  const label = windowLabel();
  const invoke = async (cmd: string, args: Record<string, unknown> = {}) => {
    if (cmd === 'plugin:event|listen') {
      const id = nextListener++;
      listeners.set(id, { event: String(args.event), cb: Number(args.handler) });
      return id;
    }
    if (cmd === 'plugin:event|unlisten') {
      listeners.delete(Number(args.eventId));
      return null;
    }
    if (cmd.startsWith('plugin:')) return null; // window/path/app 等插件：静默空
    const h: Handler | undefined = table[cmd];
    if (!h) {
      throw { code: 'E_NOT_READY', user_message: '演示数据模式：该功能没有演示数据', buttons: [], retryable: false, detail: `not_ready:mock:${cmd}` };
    }
    return h(args);
  };
  w.__TAURI_INTERNALS__ = {
    invoke,
    transformCallback(cb: (e: unknown) => void) {
      const id = nextCb++;
      w[`_${id}`] = cb;
      return id;
    },
    unregisterCallback(id: number) {
      delete w[`_${id}`];
    },
    convertFileSrc: (p: string) => p,
    metadata: { currentWindow: { label }, currentWebview: { windowLabel: label, label } },
  };
  w.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  w.__PTT_MOCK__ = { scenario: sc, emit, config };
  // N-1164 截图：`?toast=speak_off_hold` 在窗口订阅完成后发一条 true-to-spec 的一行提示（载荷是 QuickToast 本体）。
  // P2-2 修复截图：`?toast=run_off` 复现「运行关着按说话热键」的后端一行提示。
  const toastShot = new URLSearchParams(location.search).get('toast');
  if (toastShot === 'speak_off_hold') {
    setTimeout(() => dispatch('quick://toast', { text: t('quick.toast.speak_off_hold') }), 1200);
  }
  if (toastShot === 'run_off') {
    setTimeout(() => dispatch('quick://toast', { text: t('quick.toast.run_off') }), 1200);
  }
  // P2-5 修复截图：`?vmicblock=1` 让首页点「一直说」触发后端的虚拟麦前置门，就地出现原因 + 去安装。
  if (location.pathname.includes('/windows/main/') && new URLSearchParams(location.search).get('vmicblock') === '1') {
    setTimeout(() => document.querySelector<HTMLElement>('[data-testid="segmented-auto"]')?.click(), 1500);
  }
  document.documentElement.dataset.mock = sc;
  // 票 13 截图：闲置 1.5s 会把顶栏四开关整条淡出；截屏前补一次指针移动，让基线图停在完全可见态，
  // 不把 160ms 的淡出过渡拍成半透明残影（只影响演示模式）。
  if (location.pathname.includes('/overlay/')) {
    setTimeout(() => {
      document
        .querySelector<HTMLElement>('[data-testid="overlay-shell"]')
        ?.dispatchEvent(new PointerEvent('pointermove', { bubbles: true }));
    }, 1200);
  }
  // 票 27 截图辅助（仅演示模式）：退出确认由后端广播触发；关运行告知由真实点击触发。
  if (sc === 'quit') {
    setTimeout(
      () => dispatch('quit_confirm', { action: 'confirm', reasons: ['record'], subtitle_notice: true }),
      400,
    );
  }
  if (sc === 'runoff') {
    setTimeout(() => {
      const sel = location.pathname.includes('/panel/')
        ? '[data-testid="panel-run-group"] [role="switch"]'
        : '[data-testid="run-switch"]';
      document.querySelector<HTMLElement>(sel)?.click();
    }, 600);
  }
  // 票 47 截图：面板各段的展开 / 开态由界面元素点击触发（不直接改组件状态）。
  // 参数：gloss=1 术语表展开；voices=1 音色展开全部；live=1 一直说开；touch=1 运行关时改设备。
  // on=1 一次打开字幕 / 听译文 / 记录 / 及时总结 / 一直说，用于六开关全开对照。
  if (location.pathname.includes('/panel/')) {
    const q = new URLSearchParams(location.search);
    const click = (selector: string, delay: number) =>
      setTimeout(() => document.querySelector<HTMLElement>(selector)?.click(), delay);
    if (q.get('gloss') === '1') click('[data-testid="panel-glossary-toggle"]', 700);
    if (q.get('voices')) {
      const v = q.get('voices');
      const lang = v?.startsWith('en') ? 'en' : 'zh';
      click(`[data-testid="voice-slot-${lang}-change"]`, 600);
      if (v?.endsWith('_all')) click(`[data-testid="voice-expand-${lang}"]`, 1000);
    }
    if (q.get('live') === '1' || q.get('on') === '1') {
      click('[data-testid="panel-speak-live"] [role="switch"]', 650);
      click('[data-testid="panel-speak-live"] [role="switch"]', 950);
    }
    if (q.get('sub') === '1') click('[data-testid="panel-subtitle-row"] [role="switch"]', 700);
    if (q.get('on') === '1') {
      click('[data-testid="panel-subtitle-row"] [role="switch"]', 700);
      click('[data-testid="panel-listen-row"] [role="switch"]', 750);
      click('[data-testid="panel-record-row"] [role="switch"]', 800);
      click('[data-testid="panel-minutes-row"] [role="switch"]', 850);
    }
    if (q.get('touch') === '1') {
      setTimeout(() => {
        const el = document.querySelector<HTMLSelectElement>('[data-testid="panel-device-input"]');
        if (!el) return;
        el.value = 'AirPods Pro';
        el.dispatchEvent(new Event('change', { bubbles: true }));
      }, 1200);
    }
  }
  // N-1155 首页声音两槽：只点界面元素展开该语言列表，不直接改组件状态。
  // 六组默认折叠在 <details> 里，先点摘要展开详情，否则声音槽的点击落在隐藏内容上、截图没有变化。
  if (location.pathname.includes('/windows/main/') && voiceShot) {
    const lang = voiceShot.startsWith('en') ? 'en' : 'zh';
    setTimeout(() => {
      const details = document.querySelector<HTMLDetailsElement>('[data-testid="home-groups-details"]');
      if (details && !details.open) details.querySelector('summary')?.click();
      setTimeout(() => {
        document.querySelector<HTMLElement>(`[data-testid="voice-slot-${lang}-change"]`)?.click();
        if (voiceShot === 'zh_all' || voiceShot === 'en_all') {
          setTimeout(() => document.querySelector<HTMLElement>(`[data-testid="voice-expand-${lang}"]`)?.click(), 400);
        }
        // 试听失败截图：列表展开后点未下载的 Kokoro 项「试听」，行内出现失败原因。
        if (new URLSearchParams(location.search).get('preview') === 'fail') {
          setTimeout(
            () => document.querySelector<HTMLElement>(`[data-testid="voice-preview-${lang}-kokoro-46"]`)?.click(),
            400,
          );
        }
      }, 300);
    }, 700);
  }
  // 票 33 截图：?terms=table 进第一张表；?terms=delete 再打开整表删除的现行确认。
  // 仅演示模式；只点界面元素，不直接改组件状态。
  const termsShot = new URLSearchParams(location.search).get('terms');
  if (termsShot === 'table' || termsShot === 'delete') {
    setTimeout(() => {
      if (termsShot === 'delete') {
        document.querySelector<HTMLElement>('[data-testid="terms-delete-g1"]')?.click();
      } else {
        document.querySelector<HTMLElement>('[data-testid="terms-open-g1"]')?.click();
      }
    }, 700);
  }
}
