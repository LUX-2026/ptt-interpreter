// 响应式的系统偏好（`prefers-contrast` / `prefers-reduced-motion` / `prefers-reduced-transparency`…）：
// 挂载时求值一次、之后系统设置变了（用户在会议中途打开“增强对比度”）要跟着变——只读一次会停在旧值（P3-v2-14-3）。
// 没有 matchMedia（单测环境）时恒为 false；监听接口兼容老式 addListener。

export class MediaFlag {
  current = $state(false);
  private mq: MediaQueryList | null = null;
  private onChange = (e: MediaQueryListEvent) => {
    this.current = e.matches;
  };

  constructor(query: string) {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return;
    try {
      this.mq = window.matchMedia(query);
    } catch {
      return;
    }
    this.current = this.mq.matches;
    if (typeof this.mq.addEventListener === 'function') this.mq.addEventListener('change', this.onChange);
    else this.mq.addListener?.(this.onChange);
  }

  dispose(): void {
    const mq = this.mq;
    if (!mq) return;
    if (typeof mq.removeEventListener === 'function') mq.removeEventListener('change', this.onChange);
    else mq.removeListener?.(this.onChange);
    this.mq = null;
  }
}
