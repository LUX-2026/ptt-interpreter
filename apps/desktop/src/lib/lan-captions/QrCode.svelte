<script lang="ts">
  // 本机生成二维码（票 09）：链接不出本机、不加载网络图片（C16 已登记 uqr，MIT）。
  // 浅色底 + 深色码点，保证手机相机可扫；颜色只用令牌，不写裸色值。
  import { encode } from 'uqr';

  let {
    value,
    label,
    size = 120,
  }: {
    /** 完整访问链接（后端给的同一串，不改写）。 */
    value: string;
    /** 读屏名（如「扫码看字幕」）。 */
    label: string;
    /** 视觉边长（像素）。 */
    size?: number;
  } = $props();

  const qr = $derived(encode(value, { ecc: 'M', border: 2 }));
  const n = $derived(qr.data.length);
  const modules = $derived.by(() => {
    const out: Array<{ x: number; y: number }> = [];
    qr.data.forEach((row, y) => {
      row.forEach((dark, x) => {
        if (dark) out.push({ x, y });
      });
    });
    return out;
  });
</script>

<div class="qr-card" data-testid="lan-qr-card">
  <svg
    class="qr"
    role="img"
    aria-label={label}
    width={size}
    height={size}
    viewBox={`0 0 ${n} ${n}`}
    shape-rendering="crispEdges"
    data-testid="lan-qr"
    data-modules={modules.length}
  >
    <rect width={n} height={n} fill="var(--accent-primary)" />
    {#each modules as m (m.y * n + m.x)}
      <rect x={m.x} y={m.y} width="1" height="1" fill="var(--canvas)" />
    {/each}
  </svg>
</div>

<style>
  .qr-card {
    width: fit-content;
    padding: 6px;
    border-radius: var(--radius);
    background: var(--accent-primary);
  }

  .qr {
    display: block;
  }
</style>
