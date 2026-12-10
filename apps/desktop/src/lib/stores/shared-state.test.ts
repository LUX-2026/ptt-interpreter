// 跨窗口派生状态公共层（批 0，原 T-0090）：同一组输入下三个窗口的派生值必须逐字相同；
// 四消费者任意组合时「在听」原因与固定顺序正确；全关为「没在听」；受限且实际没跑不进原因。
// 另外覆盖真实装配点：`tray_state` + `get_config` 经 `fromBackend` → `deriveSharedState`，
// 三个窗口各自实例化 store、各自订阅同一份后端来源，不得各写一套判断。
import { describe, expect, it, vi } from 'vitest';
import {
  deriveSharedState,
  fromBackend,
  listenStatusOf,
  LISTEN_CONSUMERS,
  type BackendTray,
  type ConsumerInput,
  type ProblemSignals,
  type SharedDerivedInput,
} from './shared-derived';
import { createSharedState, type SharedStateApi } from './shared-state.svelte';

const ALL_OFF: Record<(typeof LISTEN_CONSUMERS)[number], ConsumerInput> = {
  subtitle: { on: false, available: true },
  listen_voice: { on: false, available: true },
  record: { on: false, available: true },
  minutes: { on: false, available: true },
};

const NO_PROBLEMS: ProblemSignals = {
  sharing: false,
  restricted: false,
  permissionUnknown: false,
  translateDown: false,
  setupIncomplete: false,
};

function input(over: Partial<SharedDerivedInput> = {}): SharedDerivedInput {
  return {
    runEnabled: true,
    consumers: ALL_OFF,
    speakMode: 'off',
    vmicMissing: false,
    problems: NO_PROBLEMS,
    ...over,
  };
}

function consumer(over: Partial<Record<(typeof LISTEN_CONSUMERS)[number], ConsumerInput>>) {
  return { ...ALL_OFF, ...over };
}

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

function fakeApi(config: Record<string, unknown> | null) {
  let cb: ((t: BackendTray) => void) | null = null;
  const api: SharedStateApi = {
    getConfig: async () => config,
    onTrayState: async (f) => {
      cb = f;
      return () => {
        cb = null;
      };
    },
  };
  return { api, emit: (t: BackendTray) => cb?.(t) };
}

describe('deriveSharedState：在听原因与顺序', () => {
  it('四个消费者全开：按字幕 → 听译文 → 记录 → 及时总结固定顺序（与传入对象键序无关）', () => {
    const s = deriveSharedState(
      input({
        // 故意倒序传入，验证派生不依赖对象键顺序
        consumers: {
          minutes: { on: true, available: true },
          record: { on: true, available: true },
          listen_voice: { on: true, available: true },
          subtitle: { on: true, available: true },
        },
      }),
    );
    expect(s.listen.reasons).toEqual(['subtitle', 'listen_voice', 'record', 'minutes']);
    expect(s.listen.text).toBe('在听 · 翻译字幕、听译文、记录、及时总结');
    expect(s.listen.active).toBe(true);
  });

  it('任意组合：只列开着的项，顺序仍固定（关字幕、开记录 → 在听 · 记录）', () => {
    const s = deriveSharedState(
      input({
        consumers: consumer({
          record: { on: true, available: true },
          minutes: { on: true, available: true },
        }),
      }),
    );
    expect(s.listen.reasons).toEqual(['record', 'minutes']);
    expect(s.listen.text).toBe('在听 · 记录、及时总结');
  });

  it('全关：没在听', () => {
    const s = deriveSharedState(input());
    expect(s.listen.active).toBe(false);
    expect(s.listen.reasons).toEqual([]);
    expect(s.listen.text).toBe('没在听');
  });

  it('受限且实际没跑：不列进原因；全部受限时显示没在听', () => {
    const partial = deriveSharedState(
      input({
        consumers: consumer({
          subtitle: { on: true, available: false },
          record: { on: true, available: true },
        }),
      }),
    );
    expect(partial.listen.reasons).toEqual(['record']);
    expect(partial.listen.text).toBe('在听 · 记录');

    const allBlocked = deriveSharedState(
      input({
        consumers: consumer({
          subtitle: { on: true, available: false },
          listen_voice: { on: true, available: false },
          record: { on: true, available: false },
          minutes: { on: true, available: false },
        }),
      }),
    );
    expect(allBlocked.listen.active).toBe(false);
    expect(allBlocked.listen.text).toBe('没在听');
  });

  it('运行关 = 没在听（即使消费者意愿值还开着）', () => {
    const s = deriveSharedState(
      input({
        runEnabled: false,
        consumers: consumer({ subtitle: { on: true, available: true } }),
      }),
    );
    expect(s.listen.active).toBe(false);
    expect(s.listen.text).toBe('没在听');
  });

  it('一直说开着只由 speak.mode=auto 且运行开派生', () => {
    expect(deriveSharedState(input({ speakMode: 'auto' })).onAir).toBe(true);
    expect(deriveSharedState(input({ speakMode: 'hold' })).onAir).toBe(false);
    expect(deriveSharedState(input({ speakMode: 'auto', runEnabled: false })).onAir).toBe(false);
  });
});

describe('deriveSharedState：结论优先级与受限项计数', () => {
  it('共享最高，且共享不进入「还有 N 项」计数', () => {
    const s = deriveSharedState(input({ problems: { ...NO_PROBLEMS, sharing: true, restricted: true } }));
    expect(s.conclusion.level).toBe('sharing');
    expect(s.conclusion.fixable).toBe(false);
    expect(s.conclusion.extraCount).toBe(1); // 仅「受限」计为还有 1 项
    expect(s.restrictionCount).toBe(1);
  });

  it('受限 > 权限无法确认 > 翻译断了 > 还差一步；只显示最严重的一条 + 还有 N-1 项', () => {
    const restricted = deriveSharedState(
      input({ problems: { ...NO_PROBLEMS, restricted: true, translateDown: true } }),
    );
    expect(restricted.conclusion.level).toBe('restricted');
    expect(restricted.conclusion.extraCount).toBe(1);

    const unknown = deriveSharedState(
      input({ problems: { ...NO_PROBLEMS, permissionUnknown: true, translateDown: true } }),
    );
    expect(unknown.conclusion.level).toBe('permission_unknown');

    const down = deriveSharedState(input({ problems: { ...NO_PROBLEMS, translateDown: true } }));
    expect(down.conclusion.level).toBe('translate_down');

    const setup = deriveSharedState(input({ problems: { ...NO_PROBLEMS, setupIncomplete: true } }));
    expect(setup.conclusion.level).toBe('setup_incomplete');
  });

  it('无问题：可以开会了，无「还有 N 项」', () => {
    const s = deriveSharedState(input());
    expect(s.conclusion.level).toBe('ready');
    expect(s.conclusion.text).toBe('可以开会了');
    expect(s.conclusion.extraCount).toBe(0);
  });
});

describe('fromBackend：真实装配点（tray_state + 配置快照）', () => {  it('运行态与菜单栏图标同源：优先 tray.run_enabled（票 10）', () => {
    const trayOff = deriveSharedState(
      fromBackend({
        tray: trayFixture({ run_enabled: false }),
        config: { run: { enabled: true }, subtitle: { enabled: true } },
      }),
    );
    expect(trayOff.runEnabled).toBe(false);
    expect(trayOff.listen.text).toBe('没在听');
    const trayOn = deriveSharedState(
      fromBackend({
        tray: trayFixture({ run_enabled: true }),
        config: { run: { enabled: false }, subtitle: { enabled: true } },
      }),
    );
    expect(trayOn.runEnabled).toBe(true);
  });

  it('翻译字幕开、记录开、听译文关：在听 · 翻译字幕、记录', () => {
    const derived = deriveSharedState(
      fromBackend({
        tray: trayFixture({ record_on: true }),
        config: { run: { enabled: true }, listen: { enabled: true } },
      }),
    );
    expect(derived.listen.text).toBe('在听 · 翻译字幕、记录');
  });

  it('听译文从 listen.voice 读取并强制翻译字幕；及时总结从 llm.tasks.minutes.enabled 读取', () => {
    const derived = deriveSharedState(
      fromBackend({
        tray: trayFixture(),
        config: {
          listen: { voice: true },
          llm: { tasks: { minutes: { enabled: true } } },
        },
      }),
    );
    expect(derived.listen.reasons).toEqual(['subtitle', 'listen_voice', 'minutes']);
  });

  it('toggles 之外的受限来源：采集健康态与麦克风权限', () => {
    const blocked = deriveSharedState(
      fromBackend({
        tray: trayFixture({ health: 'perm_lost' }),
        config: { subtitle: { enabled: true } },
      }),
    );
    expect(blocked.listen.text).toBe('没在听');
    expect(blocked.conclusion.level).toBe('restricted');

    const micDenied = deriveSharedState(
      fromBackend({ tray: trayFixture({ pill: { micPerm: 'denied' } }), config: null }),
    );
    expect(micDenied.conclusion.level).toBe('restricted');
  });

  it('同传箱麦克风缺项横幅 → vmicMissing（票 16 WC-2）', () => {
    expect(
      deriveSharedState(fromBackend({ tray: trayFixture({ banner: { kind: 'vmic' } }), config: null }))
        .vmicMissing,
    ).toBe(true);
    expect(deriveSharedState(fromBackend({ tray: trayFixture(), config: null })).vmicMissing).toBe(false);
  });

  it('N-1293：tray_state.room_leg 的 failed 事实进入派生（both 房间腿运行时失效）', () => {
    expect(
      deriveSharedState(fromBackend({ tray: trayFixture({ room_leg: { state: 'failed', reason: 'perm' } }), config: null }))
        .roomLegFailed,
    ).toBe(true);
    expect(
      deriveSharedState(fromBackend({ tray: trayFixture({ room_leg: { state: 'active' } }), config: null }))
        .roomLegFailed,
    ).toBe(false);
    expect(deriveSharedState(fromBackend({ tray: trayFixture(), config: null })).roomLegFailed).toBe(false);
  });

  it('共享检测、翻译熔断、AI 未配置分别映射到对应问题信号', () => {
    expect(
      deriveSharedState(fromBackend({ tray: trayFixture({ health: 'sharing_hidden' }), config: null })).conclusion
        .level,
    ).toBe('sharing');
    expect(
      deriveSharedState(
        fromBackend({ tray: trayFixture({ degraded: { reason: 'translate_down' } }), config: null }),
      ).conclusion.level,
    ).toBe('translate_down');
    expect(
      deriveSharedState(fromBackend({ tray: trayFixture({ ai_unconfigured: true }), config: null })).conclusion
        .level,
    ).toBe('setup_incomplete');
  });
});

describe('麦克风被拒的专用事实（票 #132 PERM-3）', () => {
  it('pill.micPerm=denied → micDenied；只有 perm_lost 时不冒充麦克风被拒', async () => {
    const { api, emit } = fakeApi(null);
    const s = createSharedState(api);
    await s.init();
    emit(trayFixture({ pill: { micPerm: 'denied' }, health: 'ok' }));
    expect(s.micDenied).toBe(true);
    expect(s.permissionDenied).toBe(true);
    emit(trayFixture({ pill: { micPerm: 'granted' }, health: 'perm_lost' }));
    expect(s.micDenied).toBe(false);
    expect(s.permissionDenied).toBe(true);
    s.dispose();
  });
});

describe('#153 权限 / 来源腿 / 流快照 → 在听与结论', () => {
  const listenConfig = { listen: { enabled: true } };
  const stream = (over: Partial<{ frames_1s: number; silent_ms: number | null }> = {}) => ({
    frames_1s: 0,
    silent_ms: null,
    silent_frames_after_ms: 60_000,
    ...over,
  });

  it('AUD-1：not_determined 且 0 帧 → 没在听 + 受限，绝不出现「在听」', () => {
    const tray = trayFixture({
      permission: { system_audio: 'not_determined' },
      source: 'none',
      stream: stream(),
    });
    const facts = listenStatusOf(tray);
    expect(facts.permissionMissing).toBe(true);
    expect(facts.micFallback).toBe(false);
    expect(facts.captureOk).toBe(false);

    const i = fromBackend({ tray, config: listenConfig });
    const d = deriveSharedState(i);
    expect(d.listen.text).toBe('没在听');
    expect(i.problems.permissionUnknown).toBe(true);
    expect(d.conclusion.level).toBe('restricted');
  });

  // AUD-6：快照区分 not_determined / unknown，界面同一句 + 同一动作。
  it('AUD-1 / AUD-6：not_determined 与 unknown 渲染同一句结论，快照仍区分', () => {
    const mk = (p: string) => {
      const tray = trayFixture({
        permission: { system_audio: p },
        source: 'none',
        stream: stream(),
      });
      return { tray, d: deriveSharedState(fromBackend({ tray, config: listenConfig })) };
    };
    const nd = mk('not_determined');
    const unk = mk('unknown');
    expect(nd.tray.permission?.system_audio).toBe('not_determined');
    expect(unk.tray.permission?.system_audio).toBe('unknown');
    expect(nd.d.conclusion.text).toBe(unk.d.conclusion.text);
    expect(nd.d.conclusion.level).toBe(unk.d.conclusion.level);
  });

  it('AUD-2：已授权但静音超阈值 → 受限是静音，不是权限缺失', () => {
    const i = fromBackend({
      tray: trayFixture({
        health: 'silent_frames',
        permission: { system_audio: 'granted' },
        source: 'system_audio',
        stream: stream({ silent_ms: 70_000 }),
      }),
      config: listenConfig,
    });
    const d = deriveSharedState(i);
    expect(i.problems.permissionUnknown).toBe(false);
    expect(d.listen.text).toBe('没在听');
    expect(d.conclusion.level).toBe('restricted');
  });

  it('AUD-2：已授权、桌面没放声、未越阈值 → 仍在听（0 帧不是权限问题）', () => {
    const i = fromBackend({
      tray: trayFixture({
        permission: { system_audio: 'granted' },
        source: 'system_audio',
        stream: stream(),
      }),
      config: listenConfig,
    });
    const d = deriveSharedState(i);
    expect(d.listen.text).toBe('在听 · 翻译字幕');
    expect(i.problems.permissionUnknown).toBe(false);
    expect(d.conclusion.level).toBe('ready');
  });

  it('AUD-4：both 麦克风兜底 →「在听（麦克风）」，不置受限；结论「还差一步」', () => {
    const i = fromBackend({
      tray: trayFixture({
        permission: { system_audio: 'denied' },
        source: 'microphone',
        stream: stream({ frames_1s: 5, silent_ms: 1_000 }),
      }),
      config: listenConfig,
    });
    const d = deriveSharedState(i);
    expect(d.listen.text).toBe('在听（麦克风） · 翻译字幕');
    expect(i.problems.restricted).toBe(false);
    expect(i.problems.permissionUnknown).toBe(true);
    expect(d.conclusion.level).toBe('permission_unknown');
    expect(d.conclusion.text).toBe('还差一步 · 去确认权限');
  });

  it('AUD-4：兜底时系统腿静音不置受限；来源腿自己越阈值才回到「没在听 + 受限」', () => {
    const systemSilentInput = fromBackend({
      tray: trayFixture({
        // health 仍表示系统腿全零，但来源腿是房间麦：不能拿系统腿 health 判受限。
        health: 'silent_frames',
        permission: { system_audio: 'denied' },
        source: 'microphone',
        stream: stream({ frames_1s: 5, silent_ms: 1_000 }),
      }),
      config: listenConfig,
    });
    const systemSilent = deriveSharedState(systemSilentInput);
    expect(systemSilent.listen.text).toBe('在听（麦克风） · 翻译字幕');
    expect(systemSilentInput.problems.restricted).toBe(false);

    const sourceSilent = deriveSharedState(
      fromBackend({
        tray: trayFixture({
          permission: { system_audio: 'denied' },
          source: 'microphone',
          stream: stream({ frames_1s: 0, silent_ms: 70_000 }),
        }),
        config: listenConfig,
      }),
    );
    expect(sourceSilent.listen.text).toBe('没在听');
    expect(sourceSilent.conclusion.level).toBe('restricted');
  });

  it('AUD-4：听源 room → not_applicable，不提系统声音权限，也不置权限无法确认', () => {
    const i = fromBackend({
      tray: trayFixture({
        permission: { system_audio: 'not_applicable' },
        source: 'microphone',
        stream: stream({ frames_1s: 5, silent_ms: 1_000 }),
      }),
      config: listenConfig,
    });
    const d = deriveSharedState(i);
    expect(d.listen.text).toBe('在听 · 翻译字幕');
    expect(i.problems.permissionUnknown).toBe(false);
    expect(d.conclusion.level).toBe('ready');
  });

  it('AUD-5：三件事互不冒充——采集死掉不改写权限；缺权限不产生 CaptureFailed', () => {
    const captureFailedInput = fromBackend({
      tray: trayFixture({
        health: 'capture_failed',
        permission: { system_audio: 'granted' },
        source: 'none',
      }),
      config: listenConfig,
    });
    expect(captureFailedInput.problems.permissionUnknown).toBe(false);

    const missingInput = fromBackend({
      tray: trayFixture({
        health: 'ok',
        permission: { system_audio: 'denied' },
        source: 'none',
        stream: stream(),
      }),
      config: listenConfig,
    });
    const missing = deriveSharedState(missingInput);
    expect(missing.conclusion.level).toBe('restricted');
    expect(missingInput.problems.permissionUnknown).toBe(true);
    // 缺权限来自快照，不是把 health 改写成 capture_failed（Ruling 1）。
    expect(missingInput.problems.restricted).toBe(true);
  });

  it('旧快照（没有 permission/source/stream）维持旧行为', () => {
    const i = fromBackend({ tray: trayFixture({ health: 'ok' }), config: listenConfig });
    const d = deriveSharedState(i);
    expect(i.problems.permissionUnknown).toBe(false);
    expect(d.listen.text).toBe('在听 · 翻译字幕');
  });
});

describe('三窗口一致性：各自实例化、读同一后端来源', () => {
  it('三个窗口实例接收同一份 tray_state 后，派生结论逐字相同且等于唯一派生函数结果', async () => {
    const config = { run: { enabled: true }, subtitle: { enabled: false }, listen: { enabled: false, voice: false } };
    const windows = [fakeApi(config), fakeApi(config), fakeApi(config)];
    const stores = windows.map((w) => createSharedState(w.api));
    await Promise.all(stores.map((s) => s.init()));

    const tray = trayFixture({ record_on: false });
    // 初始都没在听
    windows.forEach((w) => w.emit(tray));
    stores.forEach((s) => expect(s.derived.listen.text).toBe('没在听'));

    // 关字幕、开记录 → 三个窗口同时变成「在听 · 记录」
    const recordOn = trayFixture({ record_on: true });
    windows.forEach((w) => w.emit(recordOn));

    const canonical = deriveSharedState(fromBackend({ tray: recordOn, config }));
    expect(stores[0]!.derived).toEqual(canonical);
    expect(stores[1]!.derived).toEqual(canonical);
    expect(stores[2]!.derived).toEqual(canonical);
    expect(stores[0]!.derived.listen.text).toBe('在听 · 记录');
    stores.forEach((s) => s.dispose());
  });

  it('一直说开着在两个窗口上同为 true（开一直说后两处同时出现）', async () => {
    const config = { run: { enabled: true } };
    const windows = [fakeApi(config), fakeApi(config), fakeApi(config)];
    const stores = windows.map((w) => createSharedState(w.api));
    await Promise.all(stores.map((s) => s.init()));
    windows.forEach((w) => w.emit(trayFixture({ speak_mode: 'auto' })));
    expect(stores.map((s) => s.derived.onAir)).toEqual([true, true, true]);
    stores.forEach((s) => s.dispose());
  });
});

describe('听源跨窗口同源（票 A4）：config://changed 命中 link.listen.* 即重读快照', () => {
  it('首页改听源 → 面板 store 重拉配置；无关路径不重读', async () => {
    let config: Record<string, unknown> = { link: { listen: { source: 'system', room_mic: null } } };
    let reads = 0;
    let onPaths: ((p: string[]) => void) | null = null;
    const api: SharedStateApi = {
      getConfig: async () => {
        reads += 1;
        return config;
      },
      onTrayState: async () => () => {},
      onConfigChanged: async (f) => {
        onPaths = f;
        return () => {
          onPaths = null;
        };
      },
    };
    const s = createSharedState(api);
    await s.init();
    const initial = s.config;

    // 无关变化不触发重读
    onPaths!(['subtitle.enabled']);
    await Promise.resolve();
    expect(s.config).toBe(initial);
    expect(reads).toBe(1);

    // 听源变化 → 重读并更新快照（面板与首页读同一份）
    config = { link: { listen: { source: 'both', room_mic: 'u-i1' } } };
    onPaths!(['link.listen.source']);
    await vi.waitFor(() => expect(s.config).toEqual(config));
    expect(reads).toBe(2);

    // 房间麦变化同样命中
    config = { link: { listen: { source: 'both', room_mic: 'u-i2' } } };
    onPaths!(['link.listen.room_mic']);
    await vi.waitFor(() => expect(s.config).toEqual(config));
    expect(reads).toBe(3);
    s.dispose();
  });
});
