// 票 02：`config://changed` 全局订阅 + 获焦重读兜底。
// 验收：收到广播后只重算相关派生；模拟漏掉广播后获焦重读拿到最新值；两窗口以后端到达值为准。
import { describe, expect, it } from 'vitest';
import { affectsDerived, type BackendTray } from './shared-derived';
import { createSharedState, type SharedStateApi } from './shared-state.svelte';

function trayFixture(over: Partial<BackendTray> = {}): BackendTray {
  return {
    health: 'ok',
    ai_unconfigured: false,
    degraded: null,
    record_on: false,
    speak_mode: 'off',
    pill: { micPerm: 'granted' },
    ...over,
  };
}

const tick = () => new Promise((r) => setTimeout(r, 0));

interface Backend {
  config: Record<string, unknown> | null;
  tray: BackendTray | null;
  configReads: number;
}

function makeBackend(config: Backend['config'], tray: Backend['tray']) {
  const state: Backend = { config, tray, configReads: 0 };
  let trayCb: ((t: BackendTray) => void) | null = null;
  let configCb: ((paths: string[]) => void) | null = null;
  let focusCb: (() => void) | null = null;

  const api: SharedStateApi = {
    getConfig: async () => {
      state.configReads += 1;
      return state.config;
    },
    getTrayState: async () => state.tray,
    onTrayState: async (cb) => {
      trayCb = cb;
      return () => {
        trayCb = null;
      };
    },
    onConfigChanged: async (cb) => {
      configCb = cb;
      return () => {
        configCb = null;
      };
    },
    onFocus: async (cb) => {
      focusCb = cb;
      return () => {
        focusCb = null;
      };
    },
  };

  return {
    api,
    state,
    emitConfig: (paths: string[]) => configCb?.(paths),
    emitTray: (t: BackendTray) => trayCb?.(t),
    focus: () => focusCb?.(),
  };
}

const BASE_CONFIG = {
  run: { enabled: true },
  subtitle: { enabled: false },
  listen: { enabled: false, voice: false },
  llm: { tasks: { minutes: { enabled: false } } },
};

describe('affectsDerived：只认相关配置路径', () => {
  it('相关键（含父子路径）命中，无关键不命中', () => {
    expect(affectsDerived(['listen.enabled'])).toBe(true);
    expect(affectsDerived(['listen.voice'])).toBe(true);
    expect(affectsDerived(['llm.tasks.minutes.enabled'])).toBe(true);
    expect(affectsDerived(['llm'])).toBe(true);
    expect(affectsDerived(['subtitle.enabled'])).toBe(false);
    expect(affectsDerived(['hotkeys.pause_listen'])).toBe(false);
    expect(affectsDerived(['hotkeys.pause_listen', 'run.enabled'])).toBe(true);
  });
});

describe('config://changed 全局订阅', () => {
  it('收到相关广播后重读配置并就地更新派生（不重启、不重建 store）', async () => {
    const b = makeBackend(BASE_CONFIG, trayFixture());
    const store = createSharedState(b.api);
    await store.init();
    expect(store.derived.listen.text).toBe('没在听');

    b.state.config = { ...BASE_CONFIG, llm: { tasks: { minutes: { enabled: true } } } };
    b.emitConfig(['llm.tasks.minutes.enabled']);
    await tick();

    expect(store.derived.listen.text).toBe('在听 · 翻译字幕、及时总结');
    store.dispose();
  });

  it('无关广播不触发重读 / 重算', async () => {
    const b = makeBackend(BASE_CONFIG, trayFixture());
    const store = createSharedState(b.api);
    await store.init();
    const readsAfterInit = b.state.configReads;
    const before = store.derived;

    b.emitConfig(['hotkeys.pause_listen']);
    await tick();

    expect(b.state.configReads).toBe(readsAfterInit);
    expect(store.derived).toEqual(before);
    store.dispose();
  });
});

describe('获焦重读兜底（漏掉广播也要自愈）', () => {
  it('失焦期间配置与 tray 都变了、广播没收到；获焦后重读拿到最新值', async () => {
    const b = makeBackend(BASE_CONFIG, trayFixture({ record_on: false }));
    const store = createSharedState(b.api);
    await store.init();
    expect(store.derived.listen.text).toBe('没在听');

    // 模拟窗口失焦期间的变化：后端已更新，但 config://changed / tray_state 都没送达。
    b.state.config = { ...BASE_CONFIG, listen: { enabled: true, voice: false } };
    b.state.tray = trayFixture({ record_on: true });

    expect(store.displaySeq).toBe(0);
    b.focus();
    await tick();

    expect(store.derived.listen.text).toBe('在听 · 翻译字幕、记录');
    // 票 29：获焦 / 从隐藏恢复也是面板重新定位记录组的真实显示信号。
    expect(store.displaySeq).toBe(1);
    store.dispose();
  });
});

describe('两窗口以后端到达值为准', () => {
  it('两个窗口各自订阅；后端最终值广播后两处同时收敛到同一结论，不关闭', async () => {
    // 两个窗口各自实例化，但共享同一份后端（模拟同一 Rust 真源）。
    const shared = {
      config: BASE_CONFIG,
      tray: trayFixture({ record_on: false }),
      configReads: 0,
    };
    const wins: Array<ReturnType<typeof makeBackend>> = [];
    // 两个窗口的 api 都读同一份 shared，并各自持有回调。
    for (let i = 0; i < 2; i += 1) {
      const local = makeBackend(shared.config, shared.tray);
      local.api.getConfig = async () => {
        shared.configReads += 1;
        return shared.config;
      };
      local.api.getTrayState = async () => shared.tray;
      wins.push(local);
    }
    const stores = wins.map((w) => createSharedState(w.api));
    await Promise.all(stores.map((s) => s.init()));

    // 窗口 A 先改、窗口 B 后改；以后端最终到达的广播值为准。
    shared.config = { ...BASE_CONFIG, listen: { enabled: true, voice: false } };
    wins.forEach((w) => w.emitConfig(['listen.enabled']));
    await tick();
    shared.config = {
      ...BASE_CONFIG,
      listen: { enabled: true, voice: false },
      llm: { tasks: { minutes: { enabled: true } } },
    };
    wins.forEach((w) => w.emitConfig(['llm.tasks.minutes.enabled']));
    await tick();

    expect(stores.map((s) => s.derived.listen.text)).toEqual([
      '在听 · 翻译字幕、及时总结',
      '在听 · 翻译字幕、及时总结',
    ]);
    stores.forEach((s) => s.dispose());
  });
});
