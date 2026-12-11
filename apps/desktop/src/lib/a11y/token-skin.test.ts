// 设计裁定 2026-12-11 · P1「token 皮肤」（PR #187 issuecomment-7593537602 §0 / §4 / §7 第 1 步）。
// jsdom 不加载 Svelte 样式，皮肤规则用「源码 CSS 声明」断言；滚动区几何另有组件测试。
// 这里守的是：分段选择一套皮肤、发言方式只逐项禁用、启用文字不下沉到 ink-3、控件行 28、分组小标题 11/.06em。
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

const src = (file: string) => readFileSync(resolve(process.cwd(), file), 'utf8');

const escape = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** 取某条规则的声明块（选择器按字面匹配）。 */
function block(css: string, selector: string): string {
  const m = css.match(new RegExp(`${escape(selector)}\\s*\\{([^}]*)\\}`));
  expect(m, `${selector} 规则应存在`).toBeTruthy();
  return m![1]!;
}

describe('分段选择统一皮肤（§0 / §4）', () => {
  const css = src('src/lib/components/Segmented.svelte');

  it('轨道 canvas + 1px line', () => {
    const light = block(css, ':global(.ptt-seg-light)');
    expect(light).toMatch(/background:\s*var\(--canvas\)/);
    expect(light).toMatch(/border:\s*1px solid var\(--line\)/);
  });

  it('选中 surface-2 + ink + shadow-card；未选中 ink-2', () => {
    const selected = block(css, ":global(.ptt-seg-light .ptt-seg-item[data-state='on'])");
    expect(selected).toMatch(/background:\s*var\(--surface-2\)/);
    expect(selected).toMatch(/color:\s*var\(--ink\)/);
    expect(selected).toMatch(/box-shadow:\s*var\(--shadow-card\)/);
    expect(block(css, ':global(.ptt-seg-light .ptt-seg-item)')).toMatch(/color:\s*var\(--ink-2\)/);
  });

  it('禁用逐项：未选中项 opacity .4，选中项不压暗', () => {
    expect(css).toMatch(/\.ptt-seg-item:disabled:not\(\[data-state='on'\]\)\)?\s*\{[^}]*opacity:\s*0\.4/);
  });
});

describe('发言方式只逐项禁用，不整组压暗（§0 / §7 第 1 步）', () => {
  it('面板说组没有整组 opacity，未选中禁用项 opacity .4', () => {
    const css = src('src/lib/panel/SpeakGroup.svelte');
    expect(css).not.toMatch(/\.controls\.muted\s*\{/);
    expect(css).not.toMatch(/opacity:\s*0\.38/);
    expect(css).toMatch(/\.mode:disabled:not\(\.on\)\s*\{[^}]*opacity:\s*0\.4/);
  });

  it('首页说组同样不再整组压暗', () => {
    const css = src('src/lib/home/HomePage.svelte');
    expect(css).not.toMatch(/\.speak-controls\.muted\s*\{/);
    expect(css).not.toMatch(/class:muted=\{roomBlocked\}/);
  });
});

describe('控件行与说明文字（§0 / §4）', () => {
  const css = src('src/lib/link/SchemePicker.svelte');

  it('方案行最小高 28，删除 compact 26px 覆盖', () => {
    expect(block(css, '.row')).toMatch(/min-height:\s*28px/);
    expect(css).not.toMatch(/\.compact \.row\s*\{[^}]*min-height:\s*26px/);
  });

  it('成本行用 ink-2', () => {
    expect(block(css, '.cost')).toMatch(/color:\s*var\(--ink-2\)/);
  });

  it('分组小标题 ink-2、--fs-caption = 11px、letter-spacing .06em', () => {
    const title = block(src('src/lib/panel/Group.svelte'), '.title');
    expect(title).toMatch(/color:\s*var\(--ink-2\)/);
    // 裸 11px 收进令牌：组件只引用 --fs-caption，字号值由 tokens.css 单点定义。
    expect(title).toMatch(/font-size:\s*var\(--fs-caption\)/);
    expect(src('src/styles/tokens.css')).toMatch(/--fs-caption:\s*11px/);
    expect(title).toMatch(/letter-spacing:\s*0\.06em/);
  });

  it('说组声音行最小高 28（最小点击区硬线，票 47 说组）', () => {
    const item = block(src('src/lib/panel/VoiceSlots.svelte'), '.item');
    expect(item).toMatch(/min-height:\s*28px/);
  });

  it('占位符属启用态文字，用 ink-2', () => {
    expect(src('src/app.css')).toMatch(
      /input::placeholder,\s*textarea::placeholder\s*\{\s*color:\s*var\(--ink-2\)/,
    );
  });
});

describe('启用态文字不再下沉到 ink-3（§0 启用文字 bug）', () => {
  // 这些文件里原有的 ink-3 全是启用态文字（成本、说明、计数、时间戳）；改完不应再有 ink-3。
  // 图标 / 分隔线 / 禁用态文字所在的文件（LanguageGroup、ListenGroup 的 disabled 文案等）不在此列。
  const noInk3 = [
    'src/lib/link/SchemePicker.svelte',
    'src/lib/panel/GlossaryGroup.svelte',
    'src/lib/panel/DeviceGroup.svelte',
    'src/lib/home/LatencyCard.svelte',
    'src/lib/history/SummaryCard.svelte',
    'src/lib/history/ExportMenu.svelte',
    'src/lib/preflight/PreflightCard.svelte',
    'src/windows/wizard/WizardWindow.svelte',
    'src/lib/wizard/StepTranslate.svelte',
    'src/lib/wizard/StepFinish.svelte',
    'src/lib/components/TextArea.svelte',
    'src/lib/settings/subpages/TermsPage.svelte',
    'src/lib/settings/page/CapabilityMatrix.svelte',
  ];

  for (const file of noInk3) {
    it(`${file} 不再用 ink-3 写启用态文字`, () => {
      expect(src(file)).not.toContain('--ink-3');
    });
  }

  it('ListenGroup 的说明行用 ink-2（disabled 文案仍可留在 ink-3）', () => {
    expect(block(src('src/lib/panel/ListenGroup.svelte'), '.hint')).toMatch(/color:\s*var\(--ink-2\)/);
  });

  it('RunGroup 的管道阶段用 ink-2（启用态文字不下沉到 ink-3）', () => {
    expect(block(src('src/lib/panel/RunGroup.svelte'), '.phase')).toMatch(/color:\s*var\(--ink-2\)/);
  });

  it('历史页「先停止记录」说明行用 ink-2（启用态说明不下沉到 ink-3）', () => {
    const line =
      src('src/lib/history/HistoryPage.svelte')
        .split('\n')
        .find((l) => l.includes('hp-clear-all-live')) ?? '';
    expect(line).toContain('text-[var(--ink-2)]');
    expect(line).not.toContain('ink-3');
  });
});
