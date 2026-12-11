// 快捷操作的只读状态：`tray_state` 快照 + `listen_health` + `scene_changed`，字幕浮层与主窗口共用。
// 事实来源在 Rust，这里只合并、派生与“忽略/高亮”这类纯界面状态。
import { errorNotice } from './errors';
import { asSysPerm, healthNotice, type HealthNotice, type SysPerm } from './health';
import type { QuickApi, QuickErrorEvent, QuickEvents } from './api';
import { subscribeAll } from './subscribe';
import type { ListenHealth, ListenHealthData, RoomLegSnap, SceneChangedData, TrayState } from './types';

/** 切换场景后角标高亮的时长（UI设计 §22.4：循环切换时用它确认切到哪个）。 */
export const SCENE_FLASH_MS = 1500;
/** 可重试错误提示的自动消失时间（不可重试的留到用户处理）。 */
export const ERROR_TTL_MS = 15000;

/** 本会话「知道了」收起的横幅由后端 `AppState` 记住（票 133 MIC-5）：跨主窗重开仍有效，不落盘。 */
export class QuickStateStore {
  tray = $state<TrayState | null>(null);
  health = $state<ListenHealth>('ok');
  /** 旁听侧翻译健康（`listen_health.translate_broken` / `tr_fail_streak`，事实由 listen actor 计数）。 */
  translateBroken = $state(false);
  trFailStreak = $state(0);
  /** 系统声音权限的真实状态（只在 `perm_lost` 时查；N-789）：提示据此区分“没授权”与“授权没生效”。 */
  sysPerm = $state<SysPerm | null>(null);
  private permApi: QuickApi | null = null;
  private permSeq = 0;
  /** 用户点了“忽略”的那一类（恢复 ok 后清除）。 */
  private ignored = $state<ListenHealth | null>(null);
  sceneId = $state<string | null>(null);
  sceneName = $state<string | null>(null);
  sceneDirty = $state(false);
  flashScene = $state(false);
  private flashTimer: ReturnType<typeof setTimeout> | null = null;
  private sceneKnown = false;

  /** 最近一次后端 `error` 事件（含链路；用户“知道了”/恢复正常/到期后清掉）。 */
  lastError = $state<QuickErrorEvent | null>(null);
  private errorTimer: ReturnType<typeof setTimeout> | null = null;

  hotkeys: Record<string, string> = $derived(this.tray?.hotkeys ?? {});
  // 后端 error 事件优先于“听不到声音”分类：它带着具体原因与下一步（缺模型/设备/AI/诊断）
  notice: HealthNotice | null = $derived(
    this.lastError
      ? errorNotice(this.lastError.dto, this.lastError.chain, this.hotkeys)
      : this.health !== 'ok' && this.health !== this.ignored
        ? healthNotice(this.health, this.sysPerm)
        : null,
  );
  /** `both` 听源下房间影子腿的运行时状态（N-1293）；听源行据此在失效时写「只听电脑声音」。 */
  roomLeg: RoomLegSnap | null = $derived(this.tray?.room_leg ?? null);

  /** 收到后端错误：显示一行提示；可重试的（多半是单句的临时失败）到期自动消失，其余留到用户处理或旁听恢复。 */
  onError(e: QuickErrorEvent): void {
    // 同一个错误已在屏上：不重复刷屏、不重置自动消失计时（票 01：坏键每次进确认态都失败）。
    const prev = this.lastError;
    if (prev && prev.dto.code === e.dto.code && prev.dto.detail === e.dto.detail) return;
    this.lastError = e;
    this.clearErrorTimer();
    if (e.dto.retryable) this.errorTimer = setTimeout(() => this.dismissError(), ERROR_TTL_MS);
  }

  dismissError(): void {
    this.lastError = null;
    this.clearErrorTimer();
  }

  /** 提示上的“知道了/忽略”：有错误先收错误，否则忽略当前的“听不到声音”类。 */
  dismissNotice(): void {
    if (this.lastError) this.dismissError();
    else this.ignoreHealth();
  }

  private clearErrorTimer(): void {
    if (this.errorTimer) clearTimeout(this.errorTimer);
    this.errorTimer = null;
  }

  applyTray(t: TrayState): void {
    // 旁听从没在听变成在听：之前的启动失败提示已过时
    if (this.tray && this.tray.listen !== 'on' && t.listen === 'on') this.dismissError();
    this.tray = t;
    this.setHealth(t.health);
    this.setTranslateHealth(t.tr_fail_streak ?? 0, t.translate_broken ?? false);
    this.sceneId = t.scene.current_id;
    this.sceneName = t.scene.name ?? t.scenes.find((s) => s.id === t.scene.current_id)?.name ?? null;
    this.sceneDirty = t.scene.dirty;
    this.sceneKnown = true;
  }

  /** 事件带翻译健康事实；旧调用点直接给 `kind` 字符串时只更新健康分类。 */
  onListenHealth(d: ListenHealthData | ListenHealth): void {
    if (typeof d === 'string') {
      this.setHealth(d);
      return;
    }
    this.setHealth(d.kind);
    this.setTranslateHealth(d.tr_fail_streak ?? 0, d.translate_broken ?? false);
  }

  private setTranslateHealth(streak: number, broken: boolean): void {
    this.trFailStreak = streak;
    this.translateBroken = broken;
  }

  ignoreHealth(): void {
    if (this.health !== 'ok') this.ignored = this.health;
  }

  onSceneChanged(d: SceneChangedData): void {
    const changedScene = this.sceneKnown ? d.current_id !== this.sceneId : false;
    this.sceneId = d.current_id;
    this.sceneName = d.name ?? this.tray?.scenes.find((s) => s.id === d.current_id)?.name ?? null;
    this.sceneDirty = d.dirty;
    this.sceneKnown = true;
    if (this.tray) this.tray = { ...this.tray, scene: { current_id: d.current_id, dirty: d.dirty, name: this.sceneName } };
    if (changedScene || d.receipt) this.flash();
  }

  /** 订阅事件并补一次快照（先订阅再取快照，期间事件不丢）；返回取消订阅函数。 */
  async attach(api: QuickApi, ev: QuickEvents): Promise<() => void> {
    this.permApi = api;
    const off = await subscribeAll([
      () => ev.trayState((t) => this.applyTray(t)),
      () => ev.listenHealth((d) => this.onListenHealth(d)),
      () => ev.sceneChanged((d) => this.onSceneChanged(d)),
      () => ev.error((e) => this.onError(e)),
    ]);
    try {
      const snap = await api.trayState();
      if (snap && !this.tray) this.applyTray(snap);
      if (this.health === 'perm_lost' && this.sysPerm === null) void this.refreshSysPerm();
    } catch {
      // 读不到快照：等事件；界面按“未知”处理，不报错
    }
    return () => {
      off();
      this.clearErrorTimer();
      if (this.flashTimer) clearTimeout(this.flashTimer);
    };
  }

  private setHealth(k: ListenHealth): void {
    const was = this.health;
    this.health = k;
    if (k === 'ok') this.ignored = null;
    if (k === 'perm_lost' && was !== 'perm_lost') void this.refreshSysPerm();
    if (k !== 'perm_lost') this.sysPerm = null;
  }

  /** 重新查一次系统声音权限（`perms_check`，只读、不弹系统框）；查不到就回到泛化文案。重新检测按钮也走这里。 */
  async refreshSysPerm(): Promise<void> {
    const api = this.permApi;
    if (!api?.permCheck) return;
    const seq = ++this.permSeq;
    let r: SysPerm | null;
    try {
      r = asSysPerm(await api.permCheck('system_audio'));
    } catch {
      r = null;
    }
    if (seq === this.permSeq && this.health === 'perm_lost') this.sysPerm = r;
  }

  private flash(): void {
    this.flashScene = true;
    if (this.flashTimer) clearTimeout(this.flashTimer);
    this.flashTimer = setTimeout(() => {
      this.flashScene = false;
      this.flashTimer = null;
    }, SCENE_FLASH_MS);
  }
}
