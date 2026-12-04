// 字幕浮层的持久化设置：读 `subtitle.*`，写 `subtitle.show` 与 `subtitle.font_size`（经 set_config 的 JSON merge patch）。
// 乐观更新：点了立刻生效，写盘失败回滚并报告（由调用方显示一行白话）。关闭 backlog“显示内容切换不持久”的 P2。
import { parseOverlayCfg, type OverlayCfg, type SubtitleShow } from './config';
import { DEFAULT_LINK_CONFIG, readLinkConfig, type LinkConfigView } from '$lib/link/scheme';

export const FONT_MIN = 14;
export const FONT_MAX = 36;
export const FONT_STEP = 2;

/** 已在边界（或越过边界）朝外按不动；schema 允许 12–48，工具条只管 14–36，所以 12 上按“−”不会反而变大。 */
export const stepFont = (cur: number, dir: 1 | -1): number => {
  if (dir < 0 && cur <= FONT_MIN) return cur;
  if (dir > 0 && cur >= FONT_MAX) return cur;
  return Math.min(FONT_MAX, Math.max(FONT_MIN, cur + dir * FONT_STEP));
};

export interface OverlaySettingsApi {
  getConfig(): Promise<Record<string, unknown> | null>;
  setConfig(patch: Record<string, unknown>): Promise<Record<string, unknown> | null>;
}

export class OverlaySettings {
  private raw = $state<Record<string, unknown>>({});
  cfg: OverlayCfg = $derived(parseOverlayCfg(this.raw));
  /** 上一次写盘失败（已回滚）时的重试动作；Aa 弹层据此给行内“没保存上 [重试]”（01 §2.6）。成功写入任何一项即清掉。 */
  private failed = $state<(() => Promise<void>) | null>(null);
  saveFailed = $derived(this.failed !== null);
  /** `ui.announce_subtitles`：读屏礼貌播报定稿字幕（缺省 true，X-12）。 */
  announce = $state(true);
  /** 2026-11-25：顶栏四开关的真值（与面板/设置页同源，config://changed 后由 `load()` 刷新）。 */
  listenEnabled = $state(false);
  listenVoice = $state(false);
  minutesEnabled = $state(false);
  /** 双同传方案（票 05）：字幕窗顶栏唯一一处常驻方案标识读它；运行中方向由 `link_state` 覆盖。 */
  link = $state<LinkConfigView>(DEFAULT_LINK_CONFIG);
  /** 底栏「自动发送」的反面：`speak.confirm`（发送前确认，缺省 true）与设置页同一份真值。 */
  speakConfirm = $state(true);
  /** `link.cloud.fallback_local`（缺省 true）：云端降级时是否回本地——降级提示据此选「已回本地 / 已停」措辞。 */
  fallbackLocal = $state(true);
  /** `link.cloud.gemini.auth`（缺省 adc）：`E_LINK_AUTH` 的出路措辞「重新登录 / 去填写 Key」。 */
  geminiAuth = $state<'adc' | 'api_key'>('adc');

  constructor(
    private api: OverlaySettingsApi,
    private onError: (e: unknown) => void = () => {},
  ) {}

  /** 读取（启动时、场景变化后各一次）；读不到沿用当前值/缺省，不报错。 */
  async load(): Promise<boolean> {
    try {
      const c = await this.api.getConfig();
      const sub = c && typeof c === 'object' ? (c as { subtitle?: unknown }).subtitle : null;
      if (sub && typeof sub === 'object') this.raw = { ...(sub as Record<string, unknown>) };
      const ui = c && typeof c === 'object' ? (c as { ui?: unknown }).ui : null;
      if (ui && typeof ui === 'object' && typeof (ui as { announce_subtitles?: unknown }).announce_subtitles === 'boolean') {
        this.announce = (ui as { announce_subtitles: boolean }).announce_subtitles;
      }
      if (c && typeof c === 'object') {
        const listen = (c as { listen?: unknown }).listen;
        if (listen && typeof listen === 'object') {
          const l = listen as { enabled?: unknown; voice?: unknown };
          this.listenEnabled = l.enabled === true;
          this.listenVoice = l.voice === true;
        }
        const llm = (c as { llm?: unknown }).llm;
        const tasks = llm && typeof llm === 'object' ? (llm as { tasks?: unknown }).tasks : null;
        const minutes = tasks && typeof tasks === 'object' ? (tasks as { minutes?: unknown }).minutes : null;
        if (minutes && typeof minutes === 'object') this.minutesEnabled = (minutes as { enabled?: unknown }).enabled === true;
        const speak = (c as { speak?: unknown }).speak;
        if (speak && typeof speak === 'object') {
          const confirm = (speak as { confirm?: unknown }).confirm;
          if (typeof confirm === 'boolean') this.speakConfirm = confirm;
        }
        this.link = readLinkConfig(c as Record<string, unknown>);
        // 云端同传（票 06）：降级提示的措辞真值（缺省即 schema default，不回退到别的键）。
        // `readLinkConfig` 只覆盖方案/服务商/模式，这两项单独读（都读同一个 `cloud` 对象）。
        const link = (c as { link?: unknown }).link;
        const cloud = link && typeof link === 'object' ? (link as { cloud?: unknown }).cloud : null;
        if (cloud && typeof cloud === 'object') {
          const fb = (cloud as { fallback_local?: unknown }).fallback_local;
          if (typeof fb === 'boolean') this.fallbackLocal = fb;
          const gem = (cloud as { gemini?: unknown }).gemini;
          if (gem && typeof gem === 'object') {
            const auth = (gem as { auth?: unknown }).auth;
            if (auth === 'adc' || auth === 'api_key') this.geminiAuth = auth;
          }
        }
      }
      return !!sub && typeof sub === 'object';
    } catch {
      // 读不到：保持现状
      return false;
    }
  }

  setShow(show: SubtitleShow): Promise<void> {
    return this.write('show', show);
  }

  /** 顶栏「翻译字幕」：写 `listen.enabled`（手动意愿）；听译文/总结打开时显示按有效值处理。 */
  async setListenEnabled(on: boolean): Promise<void> {
    this.listenEnabled = on;
    await this.topWrite({ listen: { enabled: on } }, () => (this.listenEnabled = !on));
  }

  /** 顶栏「听译文」：写 `listen.voice`；打开时翻译字幕按强制打开显示。 */
  async setListenVoice(on: boolean): Promise<void> {
    this.listenVoice = on;
    await this.topWrite({ listen: { voice: on } }, () => (this.listenVoice = !on));
  }

  /** 顶栏「总结」：写 `llm.tasks.minutes.enabled`；打开时翻译字幕按强制打开显示。 */
  async setMinutes(on: boolean): Promise<void> {
    this.minutesEnabled = on;
    await this.topWrite({ llm: { tasks: { minutes: { enabled: on } } } }, () => (this.minutesEnabled = !on));
  }

  /** 底栏「自动发送」（仅按住模式）：勾选 = 写 `speak.confirm=false`，与设置页「发送前确认」同一份真值。 */
  async setAutoSend(on: boolean): Promise<void> {
    const prev = this.speakConfirm;
    this.speakConfirm = !on;
    await this.topWrite({ speak: { confirm: !on } }, () => (this.speakConfirm = prev));
  }

  /** 显式回本地（降级提示的「回本地」出口，spec/errors.md §E_LINK_OFFLINE/DROP）：写本方向 scheme=local。 */
  async setSchemeLocal(direction: 'listen' | 'speak'): Promise<void> {
    await this.topWrite({ link: { [direction]: { scheme: 'local' } } });
  }

  /** 依赖开着时点关翻译字幕 →「一起关」：一次写入关掉翻译字幕、听译文、总结。 */
  async turnOffListenConsumers(): Promise<void> {
    this.listenEnabled = false;
    this.listenVoice = false;
    this.minutesEnabled = false;
    await this.topWrite({ listen: { enabled: false, voice: false }, llm: { tasks: { minutes: { enabled: false } } } });
  }

  /** 顶层配置写入：失败时调用 `rollback`（单一真值仍以盘上配置为准）。 */
  private async topWrite(patch: Record<string, unknown>, rollback?: () => void): Promise<void> {
    try {
      await this.api.setConfig(patch);
      await this.load();
    } catch (e) {
      rollback?.();
      this.onError(e);
    }
  }

  /** 展开 ↔ 收成小条（形态 A/B，`subtitle.collapsed`）。 */  setCollapsed(collapsed: boolean): Promise<void> {
    return this.write('collapsed', collapsed);
  }

  /** 小/中/大 = 16/20/26 等绝对字号（Aa 弹层）；夹在 schema 范围 12–48 内。 */
  setFontSize(px: number): Promise<void> {
    if (!Number.isFinite(px)) return Promise.resolve();
    return this.write('font_size', Math.min(48, Math.max(12, Math.round(px))));
  }

  /** 不透明度（0.7–1，下限 70% 保证文字看得清；越界夹紧）。 */
  setOpacity(v: number): Promise<void> {
    if (!Number.isFinite(v)) return Promise.resolve();
    return this.write('opacity', Math.round(Math.min(1, Math.max(0.7, v)) * 100) / 100);
  }

  /** 重试上一次失败的写入。 */
  retryFailed(): Promise<void> {
    const f = this.failed;
    this.failed = null;
    return f ? f() : Promise.resolve();
  }

  /** 字号 ±1 档（步长 2，范围 14–36）；已在边界则什么也不做。 */
  async stepFont(dir: 1 | -1): Promise<void> {
    const cur = this.cfg.fontSize;
    const next = stepFont(cur, dir);
    if (next === cur) return;
    await this.write('font_size', next);
  }

  /** 写入串行化：连点时后一次等前一次落盘后再发，避免乱序写盘与“回滚到过期旧值”。 */
  private chain: Promise<void> = Promise.resolve();

  private write(key: 'show' | 'font_size' | 'collapsed' | 'opacity', value: string | number | boolean): Promise<void> {
    const had = key in this.raw;
    const prev = this.raw[key];
    this.raw = { ...this.raw, [key]: value }; // 乐观更新：立刻生效
    const job = async () => {
      try {
        const after = await this.api.setConfig({ subtitle: { [key]: value } });
        const sub = after && typeof after === 'object' ? (after as { subtitle?: unknown }).subtitle : null;
        if (sub && typeof sub === 'object') this.raw = { ...(sub as Record<string, unknown>) };
        this.failed = null;
      } catch (e) {
        this.failed = () => this.write(key, value);
        this.onError(e);
        // 失败：以盘上的真实配置为准（不回滚到可能已过期的旧值）；盘上也读不到时才回到写之前的值，
        // 免得界面停在一个没保存成功的乐观值上（P3-v2-14-5）。
        const loaded = await this.load();
        if (!loaded && this.raw[key] === value) {
          const next = { ...this.raw };
          if (had) next[key] = prev;
          else delete next[key];
          this.raw = next;
        }
      }
    };
    this.chain = this.chain.then(job, job);
    return this.chain;
  }
}
