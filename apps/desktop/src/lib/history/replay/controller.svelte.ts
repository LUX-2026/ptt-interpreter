// 重跑入口控制器（#135，界面内容契约 v4.7）：一个界面、七个状态，动作全部走 `replay_*` 命令。
// 界面只读命令返回；模式来自用户本次的选择（`replay_status` 不带 mode），不读 `.meta.json`。
import type { ReplayCurrentDto, ReplayProbeDto, ReplayStatusDto } from '$lib/bindings';
import { copyText } from '$lib/export/download';
import type { MessageKey } from '$lib/i18n';
import type { IpcResult } from '$lib/ipc';
import {
  entryState,
  failureKey,
  replaySourcePath,
  SpeakerNumbering,
  startNoticeKey,
  unavailableKey,
  type ReplayDisplayLine,
  type ReplayEntryKey,
} from './logic';
import {
  forgetRunMode,
  realReplayApi,
  rememberRunMode,
  rememberedRunMode,
  type ReplayApi,
  type ReplayModeId,
} from './services';

export type ReplayPhase =
  | 'closed'
  | 'not_ready'
  | 'selected'
  | 'running'
  | 'interrupted'
  | 'complete'
  | 'failed';

const STATUS_POLL_MS = 500;
const CURRENT_POLL_MS = 1000;
const COPIED_MS = 1500;

type CallResult<T> = { ok: true; data: T } | { ok: false; detail: string | null };

export class ReplayController {
  phase = $state<ReplayPhase>('closed');
  /** 入口三种字的事实（`replay_current`）；面板打开时也会跟着状态更新。 */
  current = $state<ReplayCurrentDto | null>(null);
  probe = $state<ReplayProbeDto | null>(null);
  pickedPath = $state<string | null>(null);
  mode = $state<ReplayModeId>('recognize_translate');
  /** 选中「只重新翻译」时第二次探活给的原因（没有产物时是固定的 RUI-5 那句）。 */
  modeNote = $state<MessageKey | null>(null);
  /** 已选/中断态的就地提示（写死的句子，按码取）。 */
  notice = $state<MessageKey | null>(null);
  runId = $state<string | null>(null);
  runMode = $state<ReplayModeId | null>(null);
  done = $state(0);
  lines = $state<ReplayDisplayLine[]>([]);
  outputJsonl = $state<string | null>(null);
  failure = $state<string | null>(null);
  diarization = $state<string | null>(null);
  busy = $state(false);
  stopping = $state(false);
  copied = $state(false);
  /** 中断态 [换文件] 的“先选后确认”：选到合法文件才出现确认块。 */
  pendingChange = $state<{ path: string; probe: ReplayProbeDto } | null>(null);
  discardOpen = $state(false);

  private numbering = new SpeakerNumbering();
  private statusTimer: ReturnType<typeof setTimeout> | null = null;
  private currentTimer: ReturnType<typeof setTimeout> | null = null;
  private copyTimer: ReturnType<typeof setTimeout> | null = null;
  /** 组件卸载后置真：在途请求 resolve 时不得再改状态或排下一次轮询（门 2 minor 2）。 */
  private disposed = false;

  constructor(private readonly api: ReplayApi = realReplayApi) {}

  get showPanel(): boolean {
    return this.phase !== 'closed';
  }

  /** 入口三种字（RUI-1）：面板里的进度比 `replay_current` 更新。 */
  get entry(): { key: ReplayEntryKey; done: number } {
    if (this.phase === 'running') return { key: 'replay.entry.running', done: this.done };
    if (this.phase === 'interrupted') return { key: 'replay.entry.interrupted', done: this.done };
    return entryState(this.current);
  }

  /** 已选态“不能开始”的原因：整个文件不可回放时按探活原因给一句。 */
  get selectedReasonKey(): MessageKey | null {
    if (this.phase !== 'selected') return null;
    if (this.probe && !this.probe.enabled) return unavailableKey(this.probe.reason);
    return null;
  }

  /** 中断态重新打开时，用产物路径反推原录音，供 [丢弃] 后回到已选态。 */
  get currentSourcePath(): string | null {
    return this.pickedPath ?? replaySourcePath(this.outputJsonl, this.runId);
  }

  async init(): Promise<void> {
    await this.refreshCurrent(true);
  }

  dispose(): void {
    this.disposed = true;
    this.clearStatusPoll();
    this.clearCurrentPoll();
    if (this.copyTimer !== null) clearTimeout(this.copyTimer);
    this.copyTimer = null;
  }

  // ───────── 入口与文件选择

  /** 点历史页入口：先问 `replay_current`；有未完成的运行就直接回到那一屏，否则弹文件框。 */
  async openEntry(): Promise<void> {
    if (this.phase !== 'closed' || this.busy) return;
    this.busy = true;
    const r = await this.call(this.api.current());
    this.busy = false;
    if (!r.ok) {
      if (r.detail === 'unavailable:replay') {
        this.phase = 'not_ready';
        return;
      }
      await this.pickAndProbe();
      return;
    }
    const cur = (r.data ?? null) as ReplayCurrentDto | null;
    this.current = cur?.run_id ? cur : null;
    if (this.current) {
      await this.reopen(this.current);
      return;
    }
    await this.pickAndProbe();
  }

  private async pickAndProbe(): Promise<void> {
    this.busy = true;
    this.notice = null;
    const picked = await this.call(this.api.pickWav());
    this.busy = false;
    if (!picked.ok) {
      this.phase = 'not_ready';
      return;
    }
    if (picked.data === null) return;
    await this.probeInto(picked.data);
  }

  /** 新选文件：先用不要求上次识别结果的档探活（RUI-2），文件事实不会因缺转写变成 0。 */
  private async probeInto(path: string): Promise<void> {
    this.busy = true;
    const r = await this.call(this.api.probe(path, 'recognize_translate', null));
    this.busy = false;
    if (!r.ok) {
      if (r.detail === 'unavailable:replay') {
        this.phase = 'not_ready';
        return;
      }
      this.phase = 'selected';
      this.pickedPath = path;
      this.probe = null;
      this.notice = 'replay.notice.start_failed';
      return;
    }
    this.applySelected(path, r.data);
  }

  private applySelected(path: string, probe: ReplayProbeDto): void {
    this.phase = 'selected';
    this.pickedPath = path;
    this.probe = probe;
    this.mode = 'recognize_translate';
    this.modeNote = probe.latest_jsonl ? null : 'replay.mode.translate_hint';
    this.notice = null;
    this.current = null;
    this.pendingChange = null;
    this.discardOpen = false;
    this.runId = null;
    this.runMode = null;
    this.done = 0;
    this.lines = [];
    this.numbering.reset();
    this.outputJsonl = null;
    this.failure = null;
    this.diarization = null;
    this.copied = false;
  }

  /** 选「只重新翻译」：有旧产物时再以该档探一次，只用来判这一档可不可用（RUI-5）。 */
  async selectMode(next: ReplayModeId): Promise<void> {
    if (this.phase !== 'selected' || this.busy) return;
    if (next !== 'translate_only') {
      this.mode = next;
      this.modeNote = null;
      return;
    }
    const latest = this.probe?.latest_jsonl;
    if (!latest) {
      this.modeNote = 'replay.mode.translate_hint';
      return;
    }
    this.busy = true;
    const r = await this.call(this.api.probe(this.pickedPath ?? '', 'translate_only', latest));
    this.busy = false;
    if (!r.ok) {
      if (r.detail === 'unavailable:replay') this.phase = 'not_ready';
      else this.modeNote = 'replay.mode.translate_hint';
      return;
    }
    if (!r.data.enabled) {
      this.modeNote = unavailableKey(r.data.reason);
      return;
    }
    this.mode = 'translate_only';
    this.modeNote = null;
  }

  // ───────── 开始 / 停止 / 续跑

  async start(): Promise<void> {
    if (this.phase !== 'selected' || this.busy || !this.probe?.enabled) return;
    const path = this.pickedPath;
    if (!path) return;
    const transcript = this.mode === 'translate_only' ? this.probe.latest_jsonl : null;
    if (this.mode === 'translate_only' && !transcript) return;
    this.busy = true;
    this.notice = null;
    const r = await this.call(this.api.start(path, this.mode, transcript));
    this.busy = false;
    if (r.ok) {
      this.beginRun(r.data.run_id, this.mode);
      return;
    }
    if (r.detail === 'unavailable:replay') {
      this.phase = 'not_ready';
      return;
    }
    const startKey = startNoticeKey(r.detail);
    if (startKey) {
      this.notice = startKey;
      return;
    }
    if (r.detail?.startsWith('invalid:')) {
      // 开始前文件被移走/换掉：留在已选态，按实际 detail 给那一句（RUI-14）。
      this.notice = failureKey(r.detail);
      return;
    }
    this.notice = 'replay.notice.start_failed';
  }

  private beginRun(runId: string, mode: ReplayModeId): void {
    this.runId = runId;
    this.runMode = mode;
    rememberRunMode(runId, mode);
    this.done = 0;
    this.lines = [];
    this.numbering.reset();
    this.outputJsonl = null;
    this.failure = null;
    this.diarization = null;
    this.notice = null;
    this.stopping = false;
    this.phase = 'running';
    this.current = { run_id: runId, state: 'running', done: 0 };
    this.clearCurrentPoll();
    this.scheduleStatus(0);
  }

  async stop(): Promise<void> {
    if (!this.runId || this.stopping) return;
    this.stopping = true;
    const r = await this.call(this.api.cancel(this.runId));
    if (!r.ok) {
      this.stopping = false;
      if (r.detail === 'unavailable:replay') this.phase = 'not_ready';
      else this.notice = 'replay.notice.action_failed';
      return;
    }
    this.scheduleStatus(100);
  }

  async resume(): Promise<void> {
    if (!this.runId || this.busy) return;
    this.busy = true;
    this.notice = null;
    const r = await this.call(this.api.resume(this.runId));
    this.busy = false;
    if (r.ok) {
      this.stopping = false;
      this.phase = 'running';
      this.current = { run_id: this.runId, state: 'running', done: this.done };
      this.scheduleStatus(0);
      return;
    }
    if (r.detail === 'invalid:missing') {
      // RUI-21：缺失保持中断态，就地给 missing 那句，断点不动。
      this.notice = 'replay.reason.missing';
      return;
    }
    if (r.detail === 'unavailable:replay') {
      this.phase = 'not_ready';
      return;
    }
    if (r.detail === 'invalid:source_changed' || r.detail === 'invalid:replay_state') {
      // 后端已把运行置为 failed：读一次状态，落到失败态。
      await this.pollStatus();
      return;
    }
    this.notice = 'replay.notice.action_failed';
  }

  // ───────── 中断态出口

  /** [换文件]：已选/完成态直接选新文件并应用探活；中断态先选后确认（RUI-17）。 */
  async changeFile(): Promise<void> {
    if (this.busy) return;
    if (this.phase === 'selected' || this.phase === 'complete') {
      await this.pickAndProbe();
      return;
    }
    if (this.phase !== 'interrupted') return;
    this.busy = true;
    this.notice = null;
    const picked = await this.call(this.api.pickWav());
    if (!picked.ok) {
      this.busy = false;
      if (picked.detail === 'unavailable:replay') this.phase = 'not_ready';
      else this.notice = 'replay.notice.action_failed';
      return;
    }
    if (picked.data === null) {
      this.busy = false;
      return;
    }
    const path = picked.data;
    const probe = await this.call(this.api.probe(path, 'recognize_translate', null));
    this.busy = false;
    if (!probe.ok) {
      if (probe.detail === 'unavailable:replay') this.phase = 'not_ready';
      else this.notice = 'replay.notice.start_failed';
      return;
    }
    if (!probe.data.enabled) {
      this.notice = unavailableKey(probe.data.reason);
      return;
    }
    this.pendingChange = { path, probe: probe.data };
    // 同一时刻只展开一处确认（门 2 minor 1）：换文件确认出现时收起丢弃确认。
    this.discardOpen = false;
  }

  cancelChange(): void {
    this.pendingChange = null;
  }

  /** 确认换文件：结束旧断点（不删产物），新文件进已选态。 */
  async confirmChange(): Promise<void> {
    const pending = this.pendingChange;
    const runId = this.runId;
    if (!pending || !runId || this.busy) return;
    this.busy = true;
    const r = await this.call(this.api.abandon(runId));
    this.busy = false;
    if (!r.ok) {
      if (r.detail === 'unavailable:replay') this.phase = 'not_ready';
      else this.notice = 'replay.notice.abandon_failed';
      return;
    }
    forgetRunMode(runId);
    this.clearStatusPoll();
    this.applySelected(pending.path, pending.probe);
    void this.refreshCurrent(true);
  }

  discard(): void {
    if (this.phase !== 'interrupted') return;
    this.discardOpen = true;
    // 同一时刻只展开一处确认（门 2 minor 1）：丢弃确认出现时收起换文件确认。
    this.pendingChange = null;
  }

  cancelDiscard(): void {
    this.discardOpen = false;
  }

  /** 丢弃（二次确认后）：删产物、回已选态；失败停在中断态并就地提示。 */
  async confirmDiscard(): Promise<void> {
    const runId = this.runId;
    if (!runId || this.busy) return;
    const source = this.currentSourcePath;
    this.busy = true;
    const r = await this.call(this.api.discard(runId));
    this.busy = false;
    if (!r.ok) {
      if (r.detail === 'unavailable:replay') this.phase = 'not_ready';
      else this.notice = 'replay.notice.discard_failed';
      return;
    }
    this.discardOpen = false;
    forgetRunMode(runId);
    this.clearStatusPoll();
    if (source) {
      const probe = await this.call(this.api.probe(source, 'recognize_translate', null));
      if (probe.ok) {
        this.applySelected(source, probe.data);
        void this.refreshCurrent(true);
        return;
      }
    }
    this.resetToClosed();
  }

  /** 失败态 [重新选择文件]：从头跑，不用后端失败记录续跑。 */
  async reselect(): Promise<void> {
    if (this.phase !== 'failed' || this.busy) return;
    await this.pickAndProbe();
  }

  async copyPath(): Promise<void> {
    // 复制的是产物路径（`output_jsonl`），不是原录音：契约只给路径文本，用户自己用访达打开。
    const path = this.outputJsonl;
    if (!path) return;
    const copied = await copyText(path);
    if (!copied) {
      this.notice = 'replay.notice.copy_failed';
      return;
    }
    this.copied = true;
    if (this.copyTimer !== null) clearTimeout(this.copyTimer);
    this.copyTimer = setTimeout(() => {
      this.copyTimer = null;
      this.copied = false;
    }, COPIED_MS);
  }

  /** 关闭面板：中断/运行记录留在后端（本次应用运行内）；完成/失败收起后不再带回。 */
  close(): void {
    const keepRunning = this.phase === 'running' && this.runId;
    const keepInterrupted = this.phase === 'interrupted' && this.runId;
    const done = this.done;
    const runId = this.runId;
    this.phase = 'closed';
    this.pendingChange = null;
    this.discardOpen = false;
    this.notice = null;
    this.stopping = false;
    this.busy = false;
    this.clearStatusPoll();
    this.clearCurrentPoll();
    this.runId = null;
    this.runMode = null;
    this.lines = [];
    this.outputJsonl = null;
    this.failure = null;
    this.diarization = null;
    this.done = 0;
    this.numbering.reset();
    this.current = keepRunning
      ? { run_id: runId, state: 'running', done }
      : keepInterrupted
        ? { run_id: runId, state: 'interrupted', done }
        : null;
    void this.refreshCurrent(true);
  }

  // ───────── 状态轮询

  private async reopen(cur: ReplayCurrentDto): Promise<void> {
    if (!cur.run_id) return;
    this.runId = cur.run_id;
    this.runMode = rememberedRunMode(cur.run_id);
    this.done = cur.done;
    this.lines = [];
    this.numbering.reset();
    this.outputJsonl = null;
    this.failure = null;
    this.diarization = null;
    this.notice = null;
    this.phase = cur.state === 'running' ? 'running' : 'interrupted';
    await this.pollStatus();
    if (this.phase === 'running') this.scheduleStatus(STATUS_POLL_MS);
  }

  private scheduleStatus(delay: number): void {
    if (this.disposed) return;
    this.clearStatusPoll();
    this.statusTimer = setTimeout(() => {
      this.statusTimer = null;
      void this.pollStatus();
    }, delay);
  }

  private clearStatusPoll(): void {
    if (this.statusTimer !== null) clearTimeout(this.statusTimer);
    this.statusTimer = null;
  }

  private async pollStatus(): Promise<void> {
    const runId = this.runId;
    if (!runId) return;
    const r = await this.call(this.api.status(runId));
    if (this.disposed) return;
    if (!r.ok) {
      if (r.detail === 'not_found:replay_run') {
        // 应用重启过：运行记录只在内存，入口回普通态，不报「找不到这次重跑」（RUI-13）。
        this.resetToClosed();
        return;
      }
      if (r.detail === 'unavailable:replay') {
        this.phase = 'not_ready';
        return;
      }
      if (this.phase === 'running') this.scheduleStatus(STATUS_POLL_MS);
      return;
    }
    this.applyStatus(r.data);
    if (this.phase === 'running') this.scheduleStatus(STATUS_POLL_MS);
  }

  private applyStatus(st: ReplayStatusDto): void {
    this.runId = st.run_id;
    this.done = st.done;
    this.lines = this.numbering.map(st.lines);
    this.outputJsonl = st.output_jsonl;
    this.failure = st.failure;
    this.diarization = st.diarization;
    if (st.state === 'running') {
      this.current = { run_id: st.run_id, state: 'running', done: st.done };
      if (this.phase !== 'closed') this.phase = 'running';
      return;
    }
    this.stopping = false;
    this.clearStatusPoll();
    if (st.state === 'interrupted') {
      this.current = { run_id: st.run_id, state: 'interrupted', done: st.done };
      if (this.phase !== 'closed') this.phase = 'interrupted';
      return;
    }
    this.current = null;
    this.clearCurrentPoll();
    if (this.phase !== 'closed') {
      this.phase = st.state === 'complete' ? 'complete' : 'failed';
    }
    if (st.state === 'complete') this.runMode = rememberedRunMode(st.run_id);
  }

  private resetToClosed(): void {
    this.clearStatusPoll();
    this.clearCurrentPoll();
    this.phase = 'closed';
    this.current = null;
    this.runId = null;
    this.runMode = null;
    this.lines = [];
    this.outputJsonl = null;
    this.failure = null;
    this.diarization = null;
    this.done = 0;
    this.notice = null;
    this.pendingChange = null;
    this.discardOpen = false;
    this.numbering.reset();
  }

  // ───────── 入口字轮询（面板关着时也要跟着后端）

  private async refreshCurrent(silent: boolean): Promise<void> {
    const r = await this.call(this.api.current());
    if (this.disposed) return;
    if (!r.ok) {
      this.current = null;
      if (!silent && r.detail === 'unavailable:replay') this.phase = 'not_ready';
      this.clearCurrentPoll();
      return;
    }
    // 命令正常返回时 data 一定是 DTO；这里仍按可空处理，避免挂载早期拿到不完整响应就抛。
    const cur = (r.data ?? null) as ReplayCurrentDto | null;
    this.current = cur?.run_id ? cur : null;
    if (this.current?.state === 'running' && this.phase === 'closed') {
      this.scheduleCurrentPoll();
    } else {
      this.clearCurrentPoll();
    }
  }

  private scheduleCurrentPoll(): void {
    if (this.disposed) return;
    if (this.currentTimer !== null) return;
    this.currentTimer = setTimeout(() => {
      this.currentTimer = null;
      void this.refreshCurrent(true);
    }, CURRENT_POLL_MS);
  }

  private clearCurrentPoll(): void {
    if (this.currentTimer !== null) clearTimeout(this.currentTimer);
    this.currentTimer = null;
  }

  private async call<T>(promise: Promise<IpcResult<T>>): Promise<CallResult<T>> {
    try {
      const r = await promise;
      return r.status === 'ok' ? { ok: true, data: r.data } : { ok: false, detail: r.error.detail };
    } catch {
      return { ok: false, detail: null };
    }
  }
}
