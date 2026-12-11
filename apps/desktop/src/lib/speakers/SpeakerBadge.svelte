<script lang="ts">
  import { speakerMark, textOn, type SpeakerColors, type SpeakerStyle } from './palette';

  // 色块 + 字母（颜色之外必有文字编码）。`name` 供读屏使用。
  let {
    label,
    name,
    style = 'color+letter',
    colors = 'auto',
  }: {
    label: string;
    name: string;
    style?: SpeakerStyle;
    colors?: SpeakerColors;
  } = $props();

  const mark = $derived(speakerMark(label, style, colors));
</script>

<span
  class="inline-flex h-5 min-w-5 items-center justify-center rounded px-1 text-xs font-semibold"
  data-testid="speaker-badge"
  data-label={label}
  role="img"
  aria-label={name}
  style:background={mark.color ?? 'transparent'}
  style:color={mark.color ? textOn(mark.color) : 'var(--ink)'}
  style:border={mark.color ? 'none' : '1px solid var(--line)'}
>
  {mark.letter ?? ''}
</span>
