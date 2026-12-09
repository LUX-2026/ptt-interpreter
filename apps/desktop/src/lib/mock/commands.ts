// 演示命令表：只覆盖各窗口首屏渲染所需的只读命令；返回值形状以 bindings.ts 为准。
import type { CheckItem, SelfTestResult } from '$lib/bindings';
import { aiConfigured } from '$lib/settings/ai/logic';
import { providerById } from '$lib/settings/ai/providers';
import { MACOS_HOTKEY_RULES } from '$lib/settings/hotkeys/macos-rules.fixture';

export type Scenario =
  | 'listening'
  | 'idle'
  | 'speaking'
  | 'playing'
  | 'stopped'
  | 'paused'
  | 'muted'
  | 'lag'
  | 'noai'
  // 票 13 截图场景：逐句译文等待（草稿已有原文、译文未到）。
  | 'waiting'
  | 'away'
  // 票 27 截图场景：崩溃恢复行（恢复运行 / 运行保持关闭）、退出确认、关运行字幕告知。
  | 'recovery'
  | 'recovery_off'
  | 'quit'
  | 'runoff'
  // 字幕窗失败态截图：failed = 旁听逐句翻译失败（票 13）；failed_noretry / failed_edited 预留。
  | 'failed'
  | 'failed_noretry'
  | 'failed_edited'
  // N-1128 截图场景：一直说路写麦失败（失败句随事实下发）。
  | 'mic_failed'
  // 票 05 截图场景：应用麦克风事实整块读不到。
  | 'mic_unreadable';
type Emit = (event: string, chain: 'listen' | 'speak' | 'sys', data: unknown) => void;
type Handler = (args: Record<string, unknown>) => unknown;

const DEMO_LINES: Array<{ chain: 'listen' | 'speak'; speaker: string; raw: string; translated: string }> = [  { chain: 'listen', speaker: 'spk1', raw: 'Let us walk through the Q3 roadmap first.', translated: '我们先过一遍第三季度的路线图。' },
  { chain: 'listen', speaker: 'spk2', raw: 'Can we move the launch date to the 15th?', translated: '能把发布日期挪到 15 号吗？' },
  { chain: 'speak', speaker: 'me', raw: '可以，但测试需要多两天。', translated: 'Yes, but testing needs two more days.' },
  { chain: 'listen', speaker: 'spk1', raw: 'That works for us. Please send the updated plan.', translated: '我们可以接受。请把更新后的计划发过来。' },
];

/** 设备状态六行截图：mock 的最后一次自测结果（`?checks=sysbad|permunknown|restricted|none`）。
 * 纯函数、查询串显式传入（单测不依赖 `location`）。
 * 缺省 = 一次已完成的正常结果（N-1173：顶部状态条不再永久停在「正在检查」）；
 * `?checks=none` 保留「还没跑过」的进度态。 */
export function mockSelftestResult(
  search: string,
  opts?: { aiMissing?: boolean; aiFailed?: boolean },
): SelfTestResult | null {
  const checks = new URLSearchParams(search).get('checks');
  if (checks === 'none') return null;
  const item = (id: string, state: string, reason: string, title: string): CheckItem => ({
    id,
    category: id.startsWith('auth.') ? 'auth' : id.startsWith('setup.') ? 'setup' : 'env',
    state,
    reason,
    proof: 'probe',
    title,
    message: '',
    fix: null,
  });
  const ok = [
    item('env.mic_path', 'pass', 'frames_ok', '麦克风'),
    item('env.capture_path', 'pass', 'loop_ok', '系统声音'),
    item('env.vmic_driver', 'pass', 'ok', '同传箱麦克风驱动'),
    item('env.vmic_path', 'pass', 'loopback_ok', '同传箱麦克风通路'),
    item('env.models', 'pass', 'loaded', '模型'),
    item('env.translate', 'pass', 'reachable', '翻译服务'),
    item('setup.translate', 'pass', 'set', '翻译设置'),
    item('auth.microphone', 'pass', 'granted', '麦克风权限'),
    item('auth.system_audio', 'pass', 'granted', '系统声音权限'),
  ];
  let items =
    checks === 'sysbad'
      ? ok.map((i) => (i.id === 'env.capture_path' ? item('env.capture_path', 'fail', 'no_frames', '系统声音') : i))
      : checks === 'permunknown'
        ? ok.map((i) =>
            i.id.startsWith('auth.') ? item(i.id, 'need_you', 'not_determined', i.title) : i,
          )
        : checks === 'restricted'
          // 票 20 截图：权限被拒 → 顶部「受限」，验证「去修」主行动作与「全部重测」降级。
          ? ok.map((i) => (i.id === 'auth.microphone' ? item('auth.microphone', 'fail', 'denied', i.title) : i))
          : ok;
  if (opts?.aiFailed) {
    items = items.map((i) => (i.id === 'env.translate' ? item('env.translate', 'fail', 'key_invalid', '翻译服务') : i));
  } else if (opts?.aiMissing) {
    items = items.map((i) =>
      i.id === 'env.translate'
        ? item('env.translate', 'need_you', 'no_key', '翻译服务')
        : i.id === 'setup.translate'
          ? item('setup.translate', 'need_you', 'unset', '翻译设置')
          : i,
    );
  }
  return {
    run_id: 'mock',
    verdict: 'ok',
    fixes: [],
    issues: [],
    unverified: [],
    at: Date.now(),
    partial: null,
    items,
    total_ms: 1800,
    trigger: 'manual',
  };
}

export function handlers(sc: Scenario, config: Record<string, unknown>, emit: Emit): Record<string, Handler> {
  const stopped = sc === 'stopped';
  const muted = sc === 'muted';
  const paused = sc === 'paused';
  const idle = sc === 'idle';
  const noai = sc === 'noai';
  const away = sc === 'away';
  const speaking = sc === 'speaking';
  const playing = sc === 'playing';
  let ui: Record<string, unknown> = { close_hint_seen: false, wizard_close_hint_seen: false, last_seen_version: null, hints_seen: [], settings_tab: null, mic_hint_collapsed: false };
  // 发言方式跟配置真源走（`?sp=off|hold|auto` 会先改 config.speak.mode，再由这里读入）。
  let speakMode = String((config.speak as Record<string, unknown> | undefined)?.mode ?? 'hold');
  // 票 33 截图：术语表多表演示数据（两栏、多表、多张同时启用、both 两侧可见）。
  // 票 59 截图：?terms=full 让 g1 恰好 200 条，演示「已满 200 条」与就地出口。
  const glossaryDemoFull = new URLSearchParams(location.search).get('terms') === 'full';
  let glossarySeq = 5;
  const gw = (word: string, target = '', misheard: string[] = [], on = true) => ({ word, target, misheard, on });
  let glossary = [
    {
      id: 'g1',
      name: '产品术语',
      direction: 'mine',
      on: true,
      words: glossaryDemoFull
        ? Array.from({ length: 200 }, (_, i) => gw(`产品词${i + 1}`))
        : [gw('Zephyr', '微风'), gw('Kokoro', '心'), gw('Kubernetes', '容器编排'), gw('Sonnet', '十四行诗')],
    },
    {
      id: 'g2',
      name: '人名与缩写',
      direction: 'mine',
      on: true,
      words: [gw('Ada', '艾达'), gw('章总', 'Zhang'), gw('Jensen Huang', '黄仁勋')],
    },
    {
      id: 'g3',
      name: '对方产品术语',
      direction: 'peer',
      on: true,
      words: [gw('Phoenix', '凤凰'), gw('Flywheel', '飞轮'), gw('Northstar', '北极星')],
    },
    { id: 'g4', name: '邻座客户名', direction: 'peer', on: false, words: [gw('Acme'), gw('Globex')] },
  ];
  const glossaryById = (id: unknown) => glossary.find((t) => t.id === String(id));

  const status = stopped
    ? { id: 'stopped', glyph: '✕', label: '已全停', tone: 'bad' }
    : paused
      ? { id: 'paused', glyph: '○', label: '旁听已暂停', tone: 'neutral' }
      : { id: 'listening', glyph: '●', label: '在听对方', tone: 'listen' };
  const trayState = () => {
    const listenCfg = config.listen as Record<string, unknown> | undefined;
    const listenEnabled = listenCfg?.enabled === true;
    const listenVoice = listenCfg?.voice === true;
    const listeningNow = !stopped && !idle && !away && (listenEnabled || listenVoice);
    return {
      status,
      meeting_active: !idle && !away,
      elapsed_s: idle ? null : 754,
      listen: !listeningNow ? 'off' : paused ? 'paused' : 'on',
      speak: { phase: speaking ? 'capturing' : playing ? 'outputting' : 'idle', muted },
      output_locked: stopped,
      on_air: false,
      offline: false,
      degraded: null,
      ai_unconfigured: noai,
      tr_fail_streak: noai ? 2 : 0,
      translate_broken: noai,
      banner: null,
      toggles: { overlay_visible: new URLSearchParams(location.search).get('overlay') !== 'hidden', listen_voice: listenVoice, speak_confirm: false, rehearsal: false },
      lang: { peer: 'en', mine: 'zh' },
      preset: { id: 'careful', degraded: false },
      scene: { current_id: 'builtin-meeting', dirty: false, name: '会议' },
      scenes: [{ id: 'builtin-meeting', name: '会议', builtin: true }],
      phrases: [{ id: 'p1', label: '请稍等', state: 'ready' }],
      can_replay: true,
      onboarding: { done: true, remaining: null },
      // 演示：?health=idle|perm_lost|silent_frames|too_quiet|asr_down|capture_failed 看“听不到声音”提示；配 ?psys=denied|nd（缺省已授权）看权限细分文案（N-789）
      health: new URLSearchParams(location.search).get('health') ?? 'ok',
      undo: null,
      hotkeys: { speak_hold: '⌃⌥Space', panic: '⌃⌥.', mute: '⌃⌥M', overlay_hide: '⌃⌥H', overlay_lock: '⌃⌥L' },
      speak_mode: speakMode,
      record_on: rec && !away,
      record_stopped: away ? { reason: 'idle', text: '长时间没有操作，记录已停止' } : null,
      stopped,
      muted,
      quit_ask: false,
      pill: { stopped, muted, micReady: true, micPerm: 'granted', driver: 'ok', llm: noai ? 'unknown' : 'ok', speakMode, phase: speaking ? 'capturing' : 'idle', passthrough: 'on', voicedRecent: listeningNow && !paused && !muted },
      undo_open: false,
      scene_active: { id: 'builtin-meeting', name: '会议' },
    };
  };

  // 字幕窗演示句：延迟发出，等窗口订阅完成
  if (location.pathname.includes('/overlay/')) {
    const engineShot = new URLSearchParams(location.search).get('engine');
    // 票 13 的两景只留一句上下文：屏幕容量是 2 句，第四句起会排队；留一句才能让失败 / 等待句稳定上屏。
    const demoLines = sc === 'failed' || sc === 'waiting' ? DEMO_LINES.slice(0, 1) : DEMO_LINES;
    (stopped || paused || idle ? [] : demoLines).forEach((l, i) => {
      setTimeout(() => {
        emit('subtitle_final', l.chain, {
          utt_id: i + 1,
          chain: l.chain,
          speaker: l.speaker,
          speaker_uncertain: false,
          raw: l.raw,
          translated: l.translated,
          engine: engineShot && i === 0 ? engineShot : null,
          ts: Date.now(),
          ended_ago_ms: 200,
        });
      }, 400 + i * 180);
    });
    // 票 13：逐句失败 / 等待译文的真实视觉证据（截图 overlay-failed / overlay-waiting）。
    // 两条都接在演示句之后发出，保证是最新一句；650ms 在截图脚本的等待之内。
    const extraId = demoLines.length + 1;
    if (sc === 'failed') {
      setTimeout(
        () =>
          emit('subtitle_final', 'listen', {
            utt_id: extraId,
            chain: 'listen',
            speaker: 'spk2',
            speaker_uncertain: false,
            raw: 'Let us keep the launch date as it is.',
            translated: null,
            engine: null,
            ts: Date.now(),
            ended_ago_ms: 200,
          }),
        650,
      );
    }
    if (sc === 'waiting') {
      setTimeout(
        () =>
          emit('subtitle_draft', 'listen', {
            utt_id: extraId,
            chain: 'listen',
            speaker: 'spk2',
            speaker_uncertain: false,
            raw: 'We can share the updated timeline after the review.',
            translated: null,
            append: false,
            ts: Date.now(),
          }),
        650,
      );
    }
    if (sc === 'lag') setTimeout(() => emit('backlog_level', 'listen', { level: 2, lag_sub_s: 8 }), 1050);
  }

  // 向导演示：?wiz=1..3 直接进入第几步（保存进度 onboarding.step，done=false）；
  // ?psys=nd|denied&pmic=nd|denied 让对应权限项处于“还没授权/被拒绝”（缺省已授权）；?vmic=explain|missing|reboot|failed 虚拟麦阶段（缺省 ready）。
  const wiz = Number(new URLSearchParams(location.search).get('wiz'));
  if (wiz >= 1 && wiz <= 4) config.onboarding = { ...((config.onboarding as object) ?? {}), step: wiz, done: false, ai_choice: wiz >= 3 ? 'cloud' : null, done_steps: wiz >= 3 ? ['ai', 'perms'] : [], later_steps: [] };
  // 截图场景：?later=1 表示在第 3 步点了「稍后再填」（完成页验证「当前翻译：还没设置」与缺失行并存）。
  if (new URLSearchParams(location.search).get('later') === '1' && config.onboarding) {
    (config.onboarding as Record<string, unknown>).ai_choice = 'later';
  }
  // 截图场景：?wizchoice=local 让第 3 步 / 完成页按「本机 AI」恢复（本机探测另由 ?local= 指定状态）。
  const wizChoice = new URLSearchParams(location.search).get('wizchoice');
  if ((wizChoice === 'local' || wizChoice === 'cloud' || wizChoice === 'later') && config.onboarding) {
    (config.onboarding as Record<string, unknown>).ai_choice = wizChoice;
  }

  // 票 09 截图：`?lan=on|failed`（失败原因可用 `?lanreason=port_in_use` 等）指定同网络看字幕的初始状态。
  const lanShot = new URLSearchParams(location.search).get('lan');
  let lanState: 'off' | 'on' | 'failed' = lanShot === 'on' ? 'on' : lanShot === 'failed' ? 'failed' : 'off';
  const lanReason = new URLSearchParams(location.search).get('lanreason') ?? 'no_lan_address';
  const lanAddress = `http://192.168.1.23:8765/?t=${'a1b2c3d4'.repeat(8)}`;
  const lanDto = () =>
    lanState === 'on'
      ? { state: 'on', address: lanAddress, error: null }
      : lanState === 'failed'
        ? { state: 'failed', address: null, error: { code: 'E_LAN_CAPTIONS_FAIL', reason: lanReason } }
        : { state: 'off', address: null, error: null };

  const none: Handler = () => null;

  // ── 历史/纪要/说话人演示数据（V2-12 视觉对照用）：?rec=1 记录中；?min=1 纪要开关开
  const q = new URLSearchParams(location.search);
  // 截图场景：?ai=1 让默认 DeepSeek 后端表现为“已保存 Key”，验证「当前翻译：DeepSeek」（掩码值同 SECRET_MASK）。
  if (q.get('ai') === '1') {
    const llm = config.llm as Record<string, unknown> | undefined;
    const backends = llm?.backends as Record<string, Record<string, unknown>> | undefined;
    if (backends?.deepseek) backends.deepseek.api_key = '********';
  }
  // 截图场景：?prov=<服务商 id> 让设置页选中该家（含历史项「已保存 · 仅保留」的对照）。
  const provId = q.get('prov');
  if (provId) {
    const p = providerById(provId);
    const llm = config.llm as Record<string, unknown> | undefined;
    if (p && llm) {
      // schema 生成的默认里 tasks/backends 可能是 null（键有 default:null），先补成对象再写截图态。
      if (!llm.backends || typeof llm.backends !== 'object') llm.backends = {};
      if (!llm.tasks || typeof llm.tasks !== 'object') llm.tasks = {};
      const backends = llm.backends as Record<string, Record<string, unknown>>;
      const tasks = llm.tasks as Record<string, Record<string, unknown>>;
      if (p.kind === 'system_mt') {
        backends[p.id] = { kind: p.kind, base_url: '', model: '', api_key: '' };
      } else {
        backends[p.id] = {
          kind: p.kind,
          base_url: p.baseUrl,
          model: p.model || (p.kind === 'ollama' ? 'qwen3:4b' : 'local-model'),
          api_key: p.local ? '' : '********',
        };
      }
      tasks.translate = { ...(tasks.translate ?? {}), mode: p.local ? 'local' : 'cloud', primary: p.id };
    }
  }
  let rec = q.get('rec') === '1';
  if (q.get('min') === '1') (((config.llm as Record<string, unknown>).tasks as Record<string, Record<string, unknown>>).minutes as Record<string, unknown>).enabled = true;
  // 首页听组截图：?sub=1 字幕开、?voice=1 听译文开（两者独立，可组合成开/关混合态）。
  if (q.get('sub') === '1') (config.subtitle as Record<string, unknown>).enabled = true;
  if (q.get('voice') === '1') (config.listen as Record<string, unknown>).voice = true;
  const day0 = new Date();
  day0.setHours(0, 0, 0, 0);
  const at = (dayOffset: number, h: number, m: number) => new Date(day0.getFullYear(), day0.getMonth(), day0.getDate() + dayOffset, h, m).getTime();
  const SESSIONS = [
    { id: 4, started_at: rec ? Date.now() - 31 * 60_000 : at(0, 14, 5), ended_at: rec ? null : at(0, 14, 35), title: null, utt_count: 6, source: 'record', has_summary: true },
    { id: 3, started_at: rec ? at(-1, 10, 2) : at(0, 10, 2), ended_at: rec ? at(-1, 10, 43) : at(0, 10, 43), title: null, utt_count: 38, source: 'record', has_summary: true },
    { id: 2, started_at: at(-1, 16, 40), ended_at: at(-1, 17, 5), title: '供应商对齐会', utt_count: 12, source: 'record', has_summary: false },
    { id: 1, started_at: at(-5, 9, 0), ended_at: at(-5, 9, 30), title: null, utt_count: 21, source: 'record', has_summary: false },
    { id: 5, started_at: at(-40, 9, 0), ended_at: at(-40, 9, 40), title: '季度复盘', utt_count: 24, source: 'record', has_summary: false },
    { id: 6, started_at: at(-75, 9, 0), ended_at: at(-75, 9, 50), title: null, utt_count: 18, source: 'record', has_summary: false },
  ];
  const SPEAKERS = [
    { id: 11, label: 'spk1', display_name: null, merged_into: null },
    { id: 12, label: 'spk2', display_name: 'Emma', merged_into: null },
    { id: 13, label: 'me', display_name: null, merged_into: null },
  ];
  // 票 12 截图/演示：逐句改译文与撤销只改内存；第二句预置为「已编辑」，让「已编辑」小标与原译文展开可见。
  const demoEdits = new Map<number, { translated: string; original: string | null; edited_at: number }>();
  let demoOpSeq = 0;
  const demoOps = new Map<number, Array<{ id: number; previous: string | null }>>();
  const DEMO_ORIGINAL = '能把发布日期改到 15 号吗？';
  const detailLines = (sid: number) => {
    const s = SESSIONS.find((x) => x.id === sid) ?? SESSIONS[1]!;
    return DEMO_LINES.concat(DEMO_LINES.slice(0, 2)).map((l, i) => {
      const text = sid === 2 && i === 0 ? { ...l, raw: 'We only discuss deadlines today.', translated: '这次只谈截止时间。' } : l;
      const id = sid * 100 + i + 1;
      const ts = s.started_at + (i + 1) * 62_000;
      const demo = demoEdits.get(id);
      return {
        id,
        ts,
        chain: text.chain,
        speaker_id: text.speaker === 'spk1' ? 11 : text.speaker === 'spk2' ? 12 : 13,
        raw: text.raw,
        translated: demo?.translated ?? text.translated,
        edited: i === 1 || demo !== undefined,
        original_translated: demo ? demo.original : i === 1 ? DEMO_ORIGINAL : null,
        edited_at: demo ? demo.edited_at : i === 1 ? ts + 90_000 : null,
        cancelled: i === 4,
        undone: false,
      };
    });
  };
  // 会后总结演示数据：段落带出处（src_utt_ids 指本场逐句 id），右列默认态与「生成总结」面板都能看到真实结构。
  const summaryFor = (sid: number) => {
    const s = SESSIONS.find((x) => x.id === sid);
    if (!s?.has_summary) return null;
    const id = (i: number) => sid * 100 + i + 1;
    return {
      text: '第三季度路线图按原计划推进，发布时间定在 15 号。\n\n测试需要多两天，计划更新后发群里。',
      provider: 'deepseek',
      prompt: '',
      updated_at: s.started_at + 1_800_000,
      entries: [
        { text: '第三季度路线图按原计划推进，发布时间定在 15 号。', src_utt_ids: [id(0), id(1)] },
        { text: '测试需要多两天，计划更新后发群里。', src_utt_ids: [id(2), id(3)] },
      ],
    };
  };
  const history = {
    // 票 20 截图：`?hist=empty` 看历史空库态的纵向堆叠。
    list_sessions: () => (q.get('hist') === 'empty' ? [] : SESSIONS),
    get_session: (a: Record<string, unknown>) => ({
      session: SESSIONS.find((s) => s.id === a.id) ?? SESSIONS[1],
      lines: detailLines(Number(a.id)),
      speakers: SPEAKERS,
      summary: summaryFor(Number(a.id)),
    }),
    // 票 12 截图：历史逐句改译文 / 撤销（只改内存）。接口形状与 bindings.ts 的 TranslationEditReceipt 一致。
    history_edit_translation: (a: Record<string, unknown>) => {
      const id = Number(a.utteranceId);
      const text = String(a.text);
      const line = detailLines(Math.floor(id / 100)).find((l) => l.id === id);
      if (!line) throw new Error('not_found:utterance');
      if (line.translated === text) {
        return { op_id: 0, utterance_id: id, translated: text, original_translated: line.original_translated, edited_at: line.edited_at };
      }
      const original = line.original_translated ?? line.translated ?? null;
      const now = Date.now();
      demoEdits.set(id, { translated: text, original, edited_at: now });
      const opId = ++demoOpSeq;
      demoOps.set(opId, [{ id, previous: line.translated ?? null }]);
      return { op_id: opId, utterance_id: id, translated: text, original_translated: original, edited_at: now };
    },
    history_undo: (a: Record<string, unknown>) => {
      const opId = Number(a.opId);
      const op = demoOps.get(opId);
      if (!op) throw new Error('not_found:history_op');
      demoOps.delete(opId);
      for (const change of op) {
        const line = detailLines(Math.floor(change.id / 100)).find((l) => l.id === change.id);
        if (!line) throw new Error('not_found:utterance');
        demoEdits.set(change.id, { translated: change.previous ?? '', original: line.original_translated, edited_at: Date.now() });
      }
      return null;
    },
    // 票 13 截图：本场同词替换预览 / 执行（只改内存；与后端同口径：句子数、取消/未定稿不计）。
    history_replace_preview: (a: Record<string, unknown>) => {
      const sid = Number(a.sessionId);
      const from = String(a.from);
      const to = String(a.to);
      if (from.trim() === '' || to.trim() === '' || from === to) throw new Error('invalid:same_text');
      return detailLines(sid).filter((l) => !l.cancelled && l.translated?.includes(from) && l.translated.replaceAll(from, to) !== l.translated).length;
    },
    history_replace: (a: Record<string, unknown>) => {
      const sid = Number(a.sessionId);
      const from = String(a.from);
      const to = String(a.to);
      const now = Date.now();
      const targets = detailLines(sid).filter((l) => !l.cancelled && l.translated?.includes(from) && l.translated.replaceAll(from, to) !== l.translated);
      if (targets.length === 0) throw new Error('invalid:no_hits');
      const opId = ++demoOpSeq;
      const changes: Array<{ id: number; previous: string | null }> = [];
      for (const line of targets) {
        changes.push({ id: line.id, previous: line.translated ?? null });
        demoEdits.set(line.id, {
          translated: (line.translated ?? '').replaceAll(from, to),
          original: line.original_translated ?? line.translated ?? null,
          edited_at: now,
        });
      }
      demoOps.set(opId, changes);
      return { op_id: opId, hits: targets.length, session_id: sid };
    },
    session_summary_generate: (a: Record<string, unknown>) => {
      const s = SESSIONS.find((x) => x.id === a.sessionId);
      if (s) s.has_summary = true;
      return summaryFor(Number(a.sessionId)) ?? { text: '演示总结', provider: 'deepseek', prompt: '', updated_at: Date.now(), entries: [] };
    },
    search_history: (a: Record<string, unknown>) => {
      const needle = String(a.query).toLowerCase();
      const out: Array<Record<string, unknown>> = [];
      for (const s of SESSIONS) {
        for (const l of detailLines(s.id)) {
          if ((l.translated + l.raw).toLowerCase().includes(needle))
            out.push({ session_id: s.id, kind: 'utterance', utterance_id: l.id, ts: l.ts, raw: l.raw, translated: l.translated, text: null, session_title: s.title, session_started_at: s.started_at });
        }
        if (`第${s.id}场会议的总结：路线图与发布日期`.toLowerCase().includes(needle))
          out.push({ session_id: s.id, kind: 'summary', utterance_id: null, ts: s.started_at + 1, raw: '', translated: null, text: '路线图与发布日期', session_title: s.title, session_started_at: s.started_at });
      }
      return out;
    },
    rename_session: (a: Record<string, unknown>) => {
      const s = SESSIONS.find((x) => x.id === a.id);
      if (s) s.title = a.title === null ? null : String(a.title);
      return s ?? SESSIONS[1];
    },
    delete_session: (a: Record<string, unknown>) => {
      const i = SESSIONS.findIndex((x) => x.id === a.id);
      if (i >= 0) SESSIONS.splice(i, 1);
      return null;
    },
    clear_history: () => {
      SESSIONS.splice(0, SESSIONS.length);
      return null;
    },
    history_disk_usage: () => 48_320,
    utt_edit_translation: none,
    speakers_view: (a: Record<string, unknown>) => ({
      speakers: SPEAKERS,
      utterances: detailLines(Number(a.sessionId)).map((l) => ({ id: l.id, speaker_id: l.speaker_id, raw: l.raw })),
    }),
    speakers_rename: () => ({ op: 'rename', op_id: 1, updated_count: 3, session_id: 3 }),
    speakers_merge: () => ({ op: 'merge', op_id: 2, updated_count: 3, session_id: 3 }),
    speakers_reassign: () => ({ op: 'reassign', op_id: 3, updated_count: 1, session_id: 3 }),
    backfill_undo: none,
    record_set: (a: Record<string, unknown>) => ((rec = a.on === true), { on: rec, count: 38, duration_s: 2460 }),
    minutes_get: () => ({
      session_id: 3,
      round: 2,
      enabled: true,
      live: rec,
      fail_streak: 0,
      items: [
        { id: 1, kind: 'decision', text: '周五发布第三季度版本', state: 'open', src_seg_ids: [301, 302], pinned: false, user_edited: false },
        { id: 2, kind: 'todo', text: '我：会后把数据表发给 Emma', state: 'open', src_seg_ids: [303], pinned: true, user_edited: false },
        { id: 3, kind: 'point', text: '收入环比增长 12%', state: 'closed', src_seg_ids: [304], pinned: false, user_edited: true },
        { id: 4, kind: 'question', text: '发布日期能否提前到 15 号？', state: 'open', src_seg_ids: [302], pinned: false, user_edited: false },
      ],
      // SPEC-MT-02 截图数据：当前话题 + 已结束话题 + 未归类条目（id 3）。
      topics: [
        { id: 2, title: '发布计划', status: 'current', summary: '', item_ids: [2, 4], started_at: 1_780_000_120_000, user_edited: false },
        { id: 1, title: '预算评审', status: 'closed', summary: '', item_ids: [1], started_at: 1_780_000_060_000, user_edited: false },
      ],
    }),
    // 票 15 截图：`?copy=fail|empty` 看剪贴板全失败与条目已空两种就地回执；缺省成功（三种表示都写入）。
    minutes_copy: () => {
      const mode = new URLSearchParams(location.search).get('copy');
      if (mode === 'fail')
        throw { code: 'E_INTERNAL', user_message: '演示数据模式：剪贴板写入失败', buttons: [], retryable: true, detail: 'copy_failed' };
      if (mode === 'empty')
        throw { code: 'E_INTERNAL', user_message: '演示数据模式：没有及时总结', buttons: [], retryable: false, detail: 'invalid:no_minutes' };
      return { html: true, rtfd: true, text: true };
    },
  } as Record<string, Handler>;

  return {
    ...history,
    get_snapshot: () => ({ api_version: 1, state: { listen: stopped || idle ? 'idle' : 'recognizing', speak: speaking ? 'capturing' : 'idle' }, gen: { listen: 0, speak: 0 }, seq: 0, session_id: idle ? null : 1, tier: 'B' }),
    get_platform_caps: () => ({
      platform: 'macos', needs_virtual_mic_driver: true, permissions_required: ['microphone', 'system_audio'], system_audio_perm_precheck: true,
      supports_nonactivating_overlay: true, overlay_hidden_from_capture: true, tray_kind: 'menu_bar',
      modifier_ctrl_alt: '⌃⌥', secret_store_name: '钥匙串', can_exclude_self_audio: true, can_per_app_audio: true, virtual_mic_in_use: false,
      // 演示数据：真实规则由后端 platform_caps 下发（票 bl-13）。
      hotkey_rules: MACOS_HOTKEY_RULES,
    }),
    get_config: () => config,
    // 票 29 截图：`?cloud=unavailable` 让云端服务商不可用（音到音灰显 + 原因）；缺省 null = 未配置但可点。
    cloud_status: () => {
      const mode = new URLSearchParams(location.search).get('cloud');
      if (mode !== 'unavailable' && mode !== 'available') return null;
      if (mode === 'unavailable') {
        return { gemini: { available: false, reason: 'adc_missing' }, doubao: { available: false, reason: 'key_missing' } };
      }
      return { gemini: { available: true, reason: null }, doubao: { available: false, reason: 'key_missing' } };
    },
    // N-1180 截图：`?usage=fail` 让用量读取真失败（失败态 + 重试按钮）；缺省返回两行演示用量。
    usage_get: (a) => {
      if (new URLSearchParams(location.search).get('usage') === 'fail') {
        throw { code: 'E_DB', user_message: '演示数据模式：用量读取失败', buttons: [], retryable: true, detail: 'mock:usage_fail' };
      }
      const range = String(a.range ?? 'session');
      return [
        { task: 'translate', backend: 'deepseek', in_tokens: range === 'month' ? 48_200 : 1200, out_tokens: range === 'month' ? 21_400 : 800, cost_est: 0.012 },
        { task: 'minutes', backend: 'ollama', in_tokens: 30_000, out_tokens: 2000, cost_est: null },
      ];
    },
    clear_usage: none,
    // 本机 AI 探测截图：`?local=not_installed|not_running|no_model|ready|loading` 指定状态；
    // 缺省按「已装但没启动」，让本地状态行有可读内容。kind 由调用方传入，与真实命令同形。
    local_llm_probe: (a) => {
      const state = new URLSearchParams(location.search).get('local') ?? 'not_running';
      const ok = state === 'ready' || state === 'no_model' || state === 'loading';
      const kind = String(a.kind ?? 'ollama');
      const hint =
        state === 'not_installed'
          ? '还没安装'
          : state === 'not_running'
            ? '已安装但没启动'
            : state === 'no_model'
              ? '已安装但还没有模型'
              : state === 'loading'
                ? '模型正在加载'
                : '本地模型已就绪';
      return {
        reachable: ok,
        state,
        models:
          state === 'ready'
            ? [{ name: kind === 'lmstudio' ? 'local-model' : 'qwen3:4b', size_b: 4, load: 'loaded' }]
            : [],
        hint,
      };
    },
    // 票 24：本机服务「已有模型」只读列表；截图里给一份可读的已加载模型。
    llm_list_models: (a) => ({
      state: 'ok',
      models: [{ id: String(a.backend ?? '') === 'lmstudio' ? 'local-model' : 'qwen3:4b', load: 'loaded' }],
      hint: '',
    }),
    // N-1155 声音两槽：Kokoro 是可选下载。`?voice=downloading|failed` 让 `tts_fixed` 行带任务。
    models_status: () => {
      const q = new URLSearchParams(location.search);
      // N-1175 截图：清单损坏到无法识别 → 完成页「重新安装同传箱 + 重新检测 / 去设置」。
      if (q.get('models') === 'broken') throw new Error('演示：模型清单读不出来');
      const voiceShot = q.get('voice');
      const ready = q.get('kokoro') === 'ready';
      const job =
        voiceShot === 'downloading'
          ? { state: 'running', done_bytes: 42, total_bytes: 100, mirror: '演示镜像', failure: null }
          : voiceShot === 'failed'
            ? { state: 'failed', done_bytes: 100, total_bytes: 100, mirror: '演示镜像', failure: { reason: 'network', message: '网络中断', hint: null } }
            : null;
      // 截图态 `?voice=melo_missing`：必需模型 tts_melo 缺失，槽行显示系统声音 + 去下载。
      // 截图态 `?voice=melo_corrupt`：必需模型内容损坏（T1），行上显示后端白话原因 + [修复]。
      const meloStatus = voiceShot === 'melo_missing' ? 'missing' : voiceShot === 'melo_corrupt' ? 'corrupt' : 'ready';
      const meloReason =
        voiceShot === 'melo_corrupt' ? '关键文件缺失、损坏或大小不对。点「修复」会重新下载。' : undefined;
      return [
        {
          id: 'tts_fixed',
          name: '更自然的声音包',
          size_bytes: 320_000_000,
          status: ready ? 'ready' : 'missing',
          note: '装上后多一批更自然的中文 / 英文声音；不装也能用自带声音。',
          source: 'download',
          engine: 'kokoro',
          languages: ['zh', 'en'],
          voice_slots: ['tts_zh', 'tts_en'],
          in_use_slots: voiceShot === 'missing' || voiceShot === 'downloading' ? ['tts_zh'] : [],
          in_plan: true,
          runnable: true,
          job,
        },
        {
          id: 'tts_melo',
          name: '中文声音模型',
          size_bytes: 120_000_000,
          status: meloStatus,
          reason: meloReason,
          note: '缺了中文朗读只能用系统声音。',
          source: 'bundled',
          engine: 'melo',
          languages: ['zh', 'en'],
          voice_slots: ['tts_zh', 'tts_en'],
          in_use_slots: voiceShot === 'missing' || voiceShot === 'downloading' ? [] : ['tts_zh'],
          in_plan: true,
          runnable: true,
          job: null,
        },
        {
          id: 'tts_vctk',
          name: '英文声音模型',
          size_bytes: 90_000_000,
          status: 'ready',
          note: '缺了英文朗读只能用系统声音。',
          source: 'bundled',
          engine: 'vctk',
          languages: ['en'],
          voice_slots: ['tts_en'],
          in_use_slots: ['tts_en'],
          in_plan: true,
          runnable: true,
          job: null,
        },
      ];
    },
    models_download: () => {
      // 演示：走真实 `download_progress` 事件路径，让行内进度与完成提示可见。
      setTimeout(
        () =>
          emit('download_progress', 'sys', {
            model: 'tts_fixed',
            file: 'kokoro',
            done_bytes: 42,
            total_bytes: 100,
            mirror: '演示镜像',
            state: 'running',
          }),
        300,
      );
      setTimeout(
        () =>
          emit('download_progress', 'sys', {
            model: 'tts_fixed',
            file: 'kokoro',
            done_bytes: 100,
            total_bytes: 100,
            mirror: '',
            state: 'done',
          }),
        1400,
      );
      return [];
    },
    models_cancel: () => null,
    // 试听只播到本机耳机；演示模式没有声音输出。`?preview=fail` 走 typedError 的 error 分支，
    // 供截图验证行内失败原因（不是抛异常，与真实命令同形态）。
    voice_preview: () => {
      if (new URLSearchParams(location.search).get('preview') === 'fail') {
        throw {
          code: 'E_TTS_FAIL',
          user_message: '这个声音现在还不能试听',
          buttons: [],
          retryable: false,
          detail: 'rejected:voice_unavailable',
        };
      }
      return null;
    },
    // 票 47 截图：设备组需要真实形状的设备清单；音色目录演示 103 项（精选 12 + 展开全部）。
    // N-1166 截图：`?hp=1` 演示“接着耳机”（自听开关可开），默认演示外放（置灰 + 原因）。
    audio_devices_list: () => {
      const q = new URLSearchParams(location.search);
      // N-1187 截图：`?devfail=1` 让设备列表读取失败，声音页自听给独立原因（不是「接上耳机就能开」）。
      if (q.get('devfail') === '1') {
        throw {
          code: 'E_DEVICE',
          user_message: '暂时读不到设备。',
          buttons: [],
          retryable: true,
          detail: 'unavailable:device_list',
        };
      }
      const hp = q.get('hp') === '1';
      return {
        inputs: [
          { name: 'MacBook Pro 麦克风', uid: 'builtin-mic' },
          { name: 'AirPods Pro', uid: 'airpods-mic' },
        ],
        outputs: [
          { name: 'MacBook Pro 扬声器', uid: 'builtin-out' },
          { name: 'AirPods Pro', uid: 'airpods-out' },
        ],
        auto_selected_output: hp
          ? { name: 'AirPods Pro', uid: 'airpods-out' }
          : { name: 'MacBook Pro 扬声器', uid: 'builtin-out' },
        rejected: [],
        self_monitor: hp
          ? { allowed: true, reason: null }
          : { allowed: false, reason: 'output_speaker' },
      };
    },
    listen_unread_count: () => ({ count: 0, first_utt_id: null, first_seq: null, pause_reasons: [] }),
    // 票 05 截图：应用麦克风事实（虚拟 / 其它设备 / 空闲三态）。?st=mic_unreadable 演示整块读不到。
    mic_routing_facts: () =>
      sc === 'mic_unreadable'
        ? { readable: false, apps: [] }
        : {
            readable: true,
            apps: [
              { name: 'Zoom', state: 'virtual', device: null },
              { name: 'Microsoft Teams', state: 'other', device: 'MacBook Pro 麦克风' },
              { name: '飞书', state: 'idle', device: null },
            ],
          },
    // 票 A6 截图：`?apps=unreadable` 演示列表读不到；`?apps=empty` 演示没有应用在出声。
    system_audio_apps: () => {
      const shot = new URLSearchParams(location.search).get('apps');
      if (shot === 'unreadable') return { readable: false, apps: [] };
      if (shot === 'empty') return { readable: true, apps: [] };
      return {
        readable: true,
        apps: [
          { name: 'Zoom', bundle_id: 'us.zoom.xos' },
          { name: 'Google Chrome', bundle_id: 'com.google.Chrome' },
          { name: '飞书', bundle_id: 'com.bytedance.lark' },
          { name: 'Music', bundle_id: 'com.apple.Music' },
        ],
      };
    },
    // 票 33 截图：术语表多表只读演示（写命令改内存，形状按 bindings.GlossaryTableDto）。
    glossary_list: () => glossary.map((t) => ({ ...t, words: [...t.words] })),
    glossary_create: (a) => {
      const t = {
        id: `g${++glossarySeq}`,
        name: String(a.name ?? '新术语表'),
        direction: String(a.direction ?? 'mine'),
        on: true,
        words: [] as ReturnType<typeof gw>[],
      };
      glossary = [...glossary, t];
      return { ...t, words: [] };
    },
    glossary_rename: (a) => {
      const t = glossaryById(a.id);
      if (!t) return null;
      t.name = String(a.name ?? t.name);
      return { ...t, words: [...t.words] };
    },
    glossary_set_enabled: (a) => {
      const t = glossaryById(a.id);
      if (!t) return null;
      t.on = Boolean(a.on);
      return { ...t, words: [...t.words] };
    },
    glossary_add_word: (a) => {
      const t = glossaryById(a.id);
      if (!t) return null;
      const w = String(a.word ?? '').trim();
      if (w && !t.words.some((x) => x.word === w)) t.words = [...t.words, gw(w)];
      return { ...t, words: [...t.words] };
    },
    glossary_update_word: (a) => {
      const t = glossaryById(a.id);
      if (!t) return null;
      const old = String(a.oldWord ?? '');
      const next = String(a.newWord ?? '');
      t.words = t.words.map((x) => (x.word === old ? { ...x, word: next } : x));
      return { ...t, words: [...t.words] };
    },
    glossary_set_word: (a) => {
      const t = glossaryById(a.id);
      if (!t) return null;
      const w = String(a.word ?? '');
      t.words = t.words.map((x) =>
        x.word === w
          ? {
              ...x,
              target: String(a.target ?? ''),
              misheard: Array.isArray(a.misheard) ? (a.misheard as string[]) : [],
              on: a.on === undefined ? x.on : Boolean(a.on),
            }
          : x,
      );
      return { ...t, words: [...t.words] };
    },
    glossary_remove_word: (a) => {
      const t = glossaryById(a.id);
      if (!t) return null;
      t.words = t.words.filter((w) => w.word !== String(a.word ?? ''));
      return { ...t, words: [...t.words] };
    },
    glossary_delete: (a) => {
      glossary = glossary.filter((t) => t.id !== String(a.id));
      return null;
    },
    // 向导保存进度（票 35）：写回内存配置并返回 IPC 结果信封，完成页才能在演示里走到。
    onboarding_set: (a) => {
      config.onboarding = { ...((config.onboarding as Record<string, unknown>) ?? {}), ...a };
      return { status: 'ok', data: null };
    },
    capability_report: () => {
      // 截图脚本用 ?detail=open 走低档演示（详情展开时能看到降级原因）。
      const low = new URLSearchParams(location.search).get('detail') === 'open';
      if (low && config.perf && typeof config.perf === 'object') {
        (config.perf as Record<string, unknown>).diarization = 'low';
      }
      return {
        tier: low ? 'C' : 'A',
        tier_source: 'auto',
        reasons: [],
        measured: false,
        perf_defaults: null,
        chip: low ? 'intel' : 'apple_silicon',
        mem_gb: low ? 8 : 16,
        os: '15.1.1',
        headroom_gb: null,
        rerun_reason: null,
        measured_age_days: null,
      };
    },
    set_config: (a) => {
      const p = (a.patch ?? {}) as Record<string, unknown>;
      const merge = (t: Record<string, unknown>, s: Record<string, unknown>) => {
        for (const [k, v] of Object.entries(s)) {
          if (v && typeof v === 'object' && !Array.isArray(v) && t[k] && typeof t[k] === 'object') merge(t[k] as Record<string, unknown>, v as Record<string, unknown>);
          else t[k] = v;
        }
      };
      merge(config, p);
      return config;
    },
    ui_state_get: () => ui,
    ui_state_set: (a) => ((ui = { ...ui, ...((a.patch ?? {}) as object) }), ui),
    // 系统翻译语言包截图：?sysmt=installed|supported|unsupported|downloading|cancelled|failed（缺省已装）。
    // downloading 让 prepare 一直挂着，截图能拍到「等待系统确认」；cancelled/failed 返回后仍是 supported。
    // supported 故意让旁听方向已装、发言方向缺包，截图里能看到两个方向分别标注。
    system_mt_status: () => {
      const shot = new URLSearchParams(location.search).get('sysmt') ?? 'installed';
      const state = shot === 'unsupported' ? 'unsupported' : shot === 'installed' ? 'installed' : 'supported';
      const reverse_state = shot === 'unsupported' ? 'unsupported' : shot === 'installed' ? 'installed' : 'installed';
      return {
        state,
        pair: { src: 'zh', dst: 'en' },
        forward_state: state,
        reverse_state,
        reverse_pair: { src: 'en', dst: 'zh' },
      };
    },
    system_mt_prepare: () => {
      const shot = new URLSearchParams(location.search).get('sysmt') ?? 'installed';
      const pair = { src: 'zh', dst: 'en' };
      const reverse_pair = { src: 'en', dst: 'zh' };
      const state = (s: string) => ({
        state: s,
        pair,
        forward_state: s,
        reverse_state: s === 'unsupported' ? 'unsupported' : 'installed',
        reverse_pair,
      });
      switch (shot) {
        case 'downloading':
          return new Promise(() => {});
        case 'cancelled':
          return { outcome: 'cancelled', state: state('supported') };
        case 'failed':
          return { outcome: 'failed', state: state('supported') };
        case 'unsupported':
          return { outcome: 'unsupported', state: state('unsupported') };
        default:
          return { outcome: 'installed', state: state('installed') };
      }
    },
    tray_state_get: trayState,
    lan_captions_status: () => lanDto(),
    lan_captions_set: (a) => ((lanState = a.enabled === true ? 'on' : 'off'), lanDto()),
    speak_mode_get: () => ({ mode: speakMode, auto_confirm_s: null }),
    speak_mode_set: (a) => {
      const wanted = String(a.mode);
      // 截图态 `?vmicblock=1`：复现后端「切一直说被同传箱麦克风前置门拦下」——不切换、只回旧模式。
      if (wanted === 'auto' && new URLSearchParams(location.search).get('vmicblock') === '1') {
        emit('speak_mic_state', 'speak', { state: 'vmic_setup' });
        return { mode: speakMode, auto_confirm_s: null };
      }
      speakMode = wanted;
      return { mode: speakMode, auto_confirm_s: null };
    },
    passthrough_state_get: () => ({ state: stopped ? 'paused' : 'passing', reason: stopped ? 'panic' : muted ? 'muted' : 'live' }),
    record_state_get: () => ({ on: rec && !away, since_ms: rec && !away ? Date.now() - 600_000 : null, count: rec && !away ? 6 : 0 }),
    // 票 27 截图：崩溃恢复行两种状态 + WB-1 字幕事实。
    recovery_abnormal_get: () =>
      sc === 'recovery' || sc === 'recovery_off'
        ? {
            count: sc === 'recovery' ? 12 : 3,
            at: Date.now() - 3_600_000,
            session_id: 42,
            run_restored: sc === 'recovery',
          }
        : null,
    recovery_abnormal_dismiss: () => null,
    unsaved_subtitle_has_content: () => sc === 'runoff',
    quit_request: () => ({
      action: 'confirm',
      reasons: ['record'],
      subtitle_notice: sc === 'quit',
    }),
    quit_save: () => ({ state: 'done', error: null }),
    // 票 25 截图：`?scenes=demo` 给常用方案页两条「我的方案」；其余 mock 场景保持空表。
    scene_list: () => {
      const demo = new URLSearchParams(location.search).get('scenes') === 'demo';
      return {
        builtin: [],
        user: demo
          ? [
              { id: 'demo.online', name: '线上大会', builtin: false, pinned: true, hotkey: 'Ctrl+Alt+Digit1', values: {} },
              { id: 'demo.interview', name: '面对面访谈', builtin: false, pinned: false, hotkey: null, values: {} },
            ]
          : [],
        state: { current_id: demo ? 'demo.online' : null, dirty: false },
      };
    },
    // 设备状态六行截图：?checks=ok|sysbad|permunknown|none；缺省见 `mockSelftestResult`。
    selftest_last_get: () =>
      mockSelftestResult(location.search, {
        aiFailed: sc === 'noai',
        aiMissing: sc !== 'noai' && !aiConfigured(config),
      }),
    window_request_key: () => ({ key: true }),
    window_release_key: () => ({ key: false }),
    overlay_set_interactive_regions: none,
    overlay_handle_state: none,
    levels_watch: none,
    perms_check: (a) => {
      const q = new URLSearchParams(location.search).get(a.kind === 'microphone' ? 'pmic' : 'psys');
      const state = q === 'nd' ? 'not_determined' : q === 'denied' ? 'denied' : 'granted';
      // 与后端 `required_perms` 同口径：系统声音恒必需；麦克风只在含发言（非 off）时必需；
      // 其它权限（输入监控/辅助功能）不在启动必需清单里。
      const required =
        a.kind === 'system_audio' || (a.kind === 'microphone' && speakMode !== 'off');
      return { kind: a.kind, state, required, satisfied: state === 'granted' };
    },
    // 票 32 二级页截图：版本号；麦克风指引两态用 `?vmic=installed` 切换（缺省=还没装好）。
    app_version: () => '1.0.0',
    build_info: () => ({ version: '1.0.0', git_sha: 'abc1234', built_at: '2026-11-21T00:00:00Z' }),
    virtual_mic_status: () => {
      const installed = new URLSearchParams(location.search).get('vmic') === 'installed';
      // 与平台 `install_guide()` 同形：未安装时给步骤（N-1172），已安装时为空。
      return {
        installed,
        display_name: 'BlackHole 2ch',
        steps: installed
          ? []
          : [
              '安装 BlackHole 2ch 驱动（需要管理员密码）',
              '安装时系统音频会中断 1-2 秒，请先暂停会议发言',
              '安装后在会议软件中把麦克风选为 “BlackHole 2ch”',
            ],
        needs_admin: !installed,
      };
    },
    // N-1173 截图：`?notify=denied` 让设备状态页出现「通知没开 · 去系统设置打开」。
    notify_permission_denied: () => new URLSearchParams(location.search).get('notify') === 'denied',
    virtual_mic_open_installer: none,
    driver_status: () => {
      const v = new URLSearchParams(location.search).get('vmic');
      const phase = v === 'explain' ? 'explain' : v === 'missing' ? 'device_missing' : v === 'reboot' ? 'reboot_required' : v === 'failed' ? 'install_failed' : 'ready';
      return { phase, steps: [], needs_admin: true, display_name: 'BlackHole 2ch' };
    },
    bench_run: () =>
      new URLSearchParams(location.search).get('os') === 'old'
        ? { outcome: 'os_unsupported', tier: null }
        : { outcome: 'passed', tier: 'A' },
    wizard_open_pending: none,
  };
}
