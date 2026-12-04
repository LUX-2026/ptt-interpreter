// 语种不符提示（ADR-0009 §5）：识别出的文字连续 N 句（默认 3，配置 `minutes.lang_mismatch_n`）与所选对方语言
// 的文字系不符，才提示一次；只提示，绝不自动切换语言。与 crates/minutes/src/lang.rs 同一口径
// （按文字系：中日韩 vs 拉丁字母；同为拉丁字母的语言之间无法区分，属已知局限，待确认是否需要语言检测库）。
// 太短（有效字符 <4）、纯数字/符号的句子不计数也不打断连续计数。

export type Script = 'cjk' | 'latin';

function isCjk(code: number): boolean {
  return (
    (code >= 0x3040 && code <= 0x30ff) ||
    (code >= 0x3400 && code <= 0x4dbf) ||
    (code >= 0x4e00 && code <= 0x9fff) ||
    (code >= 0xac00 && code <= 0xd7af)
  );
}

/** 主导文字系；有效字符不足 4 个返回 null。 */
export function dominantScript(text: string): Script | null {
  let cjk = 0;
  let latin = 0;
  for (const ch of text) {
    const c = ch.codePointAt(0) ?? 0;
    if (isCjk(c)) cjk += 1;
    else if ((c >= 0x41 && c <= 0x5a) || (c >= 0x61 && c <= 0x7a)) latin += 1;
  }
  if (cjk + latin < 4) return null;
  return cjk >= latin ? 'cjk' : 'latin';
}

export function scriptOfLang(code: string): Script {
  const base = code.split(/[-_]/)[0]?.toLowerCase() ?? '';
  return base === 'zh' || base === 'ja' || base === 'ko' ? 'cjk' : 'latin';
}

export const DEFAULT_MISMATCH_N = 3;

/** 功能设计 §18：两次提示至少相隔 10 分钟；点“忽略”后 30 分钟内不再提示。 */
export const MISMATCH_COOLDOWN_MS = 10 * 60_000;
export const MISMATCH_IGNORE_MS = 30 * 60_000;

export interface LangGuardOptions {
  /** 注入时钟（毫秒），测试用；默认 Date.now。 */
  clock?: () => number;
  cooldownMs?: number;
  ignoreMs?: number;
}

export class LangGuard {
  private expected: Script;
  private readonly n: number;
  private readonly clock: () => number;
  private readonly cooldownMs: number;
  private readonly ignoreMs: number;
  private streak = 0;
  private warned = false;
  private lastWarnAt: number | null = null;
  private ignoreUntil = 0;

  constructor(expectedLang: string, n: number = DEFAULT_MISMATCH_N, opts: LangGuardOptions = {}) {
    this.expected = scriptOfLang(expectedLang);
    this.n = Number.isFinite(n) ? Math.max(1, Math.floor(n)) : DEFAULT_MISMATCH_N;
    this.clock = opts.clock ?? Date.now;
    this.cooldownMs = opts.cooldownMs ?? MISMATCH_COOLDOWN_MS;
    this.ignoreMs = opts.ignoreMs ?? MISMATCH_IGNORE_MS;
  }

  /** 用户改了对方语言后调用：按新语言重新计数，并取消“忽略”（冷却仍保留）。 */
  setExpected(lang: string): void {
    this.expected = scriptOfLang(lang);
    this.streak = 0;
    this.warned = false;
    this.ignoreUntil = 0;
  }

  /** 用户点了“忽略 30 分钟”：期间即使连续不符也不再提示。 */
  ignore(): void {
    this.ignoreUntil = this.clock() + this.ignoreMs;
  }

  private mayWarn(now: number): boolean {
    if (now < this.ignoreUntil) return false;
    return this.lastWarnAt === null || now - this.lastWarnAt >= this.cooldownMs;
  }

  /** 喂一句定稿识别文本；返回 true 表示“刚好连续 N 句不符，应提示一次”（恢复一致前不再重复）。 */
  observe(text: string): boolean {
    const s = dominantScript(text);
    if (s === null) return false;
    if (s === this.expected) {
      this.streak = 0;
      this.warned = false;
      return false;
    }
    this.streak += 1;
    const now = this.clock();
    // 冷却/忽略期内只累计、不提示（也不置 warned）：期满后若仍在连续不符，下一句就会提示
    if (this.streak >= this.n && !this.warned && this.mayWarn(now)) {
      this.warned = true;
      this.lastWarnAt = now;
      return true;
    }
    return false;
  }
}
