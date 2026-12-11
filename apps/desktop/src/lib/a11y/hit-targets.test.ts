// 票 10：命中区 ≥ 令牌 hit-min（28×28）——HelpTip / Switch / Slider（主窗与 HUD）。
// 不改视觉尺寸：HelpTip 视觉仍是 14px 图标、Switch 38×22、Slider 轨道 4px + 拇指 16px。
// jsdom 不加载 Svelte 样式，几何用「渲染后的结构类 + 源码 CSS 声明」两侧断言；真实屏幕证据见票末截图。
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import HelpTip from '$lib/components/HelpTip.svelte';
import Switch from '$lib/components/Switch.svelte';
import Slider from '$lib/components/Slider.svelte';
import HudSlider from '$lib/components/hud/Slider.svelte';

afterEach(cleanup);

const src = (file: string) => readFileSync(resolve(process.cwd(), file), 'utf8');

describe('HelpTip 命中区', () => {
  it('按钮框 28×28（size-7），图标仍 14px，负外边距不撑大布局', () => {
    render(HelpTip, { props: { text: '说明' } });
    const b = screen.getByRole('button', { name: '说明' });
    expect(b.className).toContain('size-7');
    expect(b.className).toContain('-m-1');
    expect(b.className).toContain('items-center');
  });
});

describe('Switch 命中区', () => {
  it('视觉 38×22 不变，内核 ::after 外扩使有效命中 ≥28（-inset-x-3 / -inset-y-2）', () => {
    render(Switch, { props: { label: '开关', checked: false } });
    const el = screen.getByRole('switch', { name: '开关' });
    // 视觉尺寸由内联 Tailwind 钉住；扩区来自内核根节点的伪元素，jsdom 不算伪元素，断言结构类。
    expect(el.className).toContain('data-[size=default]:h-[22px]!');
    expect(el.className).toContain('data-[size=default]:w-[38px]!');
    expect(el.className).toContain('after:-inset-x-3');
    expect(el.className).toContain('after:-inset-y-2');
  });
});

describe('Slider 命中区', () => {
  it('主窗：根高 28（轨道 4 / 拇指 16 不变）', () => {
    render(Slider, { props: { value: 50, label: '透明度' } });
    const css = src('src/lib/components/Slider.svelte');
    expect(css).toMatch(/:global\(\.ptt-slider-root\)\s*\{[^}]*height:\s*28px/);
    expect(css).toMatch(/\.ptt-slider-track\s*\{[^}]*height:\s*4px/);
  });

  it('HUD：根高 28（轨道 4 / 拇指 16 不变）', () => {
    render(HudSlider, { props: { value: 50, label: '透明度' } });
    const css = src('src/lib/components/hud/Slider.svelte');
    expect(css).toMatch(/:global\(\.hud-slider-root\)\s*\{[^}]*height:\s*28px/);
    expect(css).toMatch(/\.hud-slider-track\s*\{[^}]*height:\s*4px/);
  });
});

describe('快捷面板可点行命中区（票 15：票 10 的 ≥28 规则覆盖到面板）', () => {
  const panel = (file: string) => src(`src/lib/panel/${file}`);
  const block = (css: string, selector: string) => {
    const m = css.match(new RegExp(`${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*\\{([^}]*)\\}`));
    expect(m, `${selector} 规则应存在`).toBeTruthy();
    return m![1]!;
  };
  const expect28 = (css: string, selector: string) => {
    const body = block(css, selector);
    expect(body).toMatch(/min-width:\s*28px/);
    expect(body).toMatch(/min-height:\s*28px/);
  };

  it('文字动作六处共用 styles/panel.css 的 .panel-link（命中区 ≥28×28）', () => {
    expect28(src('src/styles/panel.css'), '.panel-link');
    for (const file of [
      'VoiceSlots.svelte',
      'DeviceGroup.svelte',
      'RunGroup.svelte',
      'ListenGroup.svelte',
      'SpeakGroup.svelte',
      'GlossaryGroup.svelte',
    ]) {
      const css = panel(file);
      // 组件引入共享皮肤，并在行内动作上使用共享类；本地 .link 只留布局差异，不再复制命中区声明。
      expect(css).toContain("'../../styles/panel.css'");
      expect(css).toMatch(/class="[^"]*\bpanel-link\b/);
      const local = css.match(/\.link\s*\{([^}]*)\}/);
      if (local) {
        expect(local[1]).not.toMatch(/min-width:\s*28px/);
        expect(local[1]).not.toMatch(/min-height:\s*28px/);
      }
    }
  });

  it('模式行 / 未读入口 / 术语行 / 静默退出', () => {
    expect(block(panel('SpeakGroup.svelte'), '.mode')).toMatch(/min-height:\s*28px/);
    expect28(panel('ListenGroup.svelte'), '.unread');
    expect(block(panel('GlossaryGroup.svelte'), '.table-row')).toMatch(/min-height:\s*28px/);
    expect(block(panel('ExitGroup.svelte'), ".exit-btn[data-variant='quiet']")).toMatch(/min-height:\s*28px/);
  });
});

describe('HUD 文本按钮共享类（票 15：收口三处内联 .btn 与两处局部 .hud-btn）', () => {
  const hudCss = src('src/styles/hud.css');

  it('styles/hud.css 的 .hud-btn：视觉 24、命中靠 ::after 外扩到 ≥28', () => {
    const body = hudCss.match(/\.hud-btn\s*\{([^}]*)\}/)![1]!;
    expect(body).toMatch(/min-width:\s*var\(--hit-hud\)/);
    expect(body).toMatch(/height:\s*24px/);
    expect(hudCss).toMatch(/\.hud-btn::after\s*\{[^}]*inset:\s*-2px 0/);
    expect(hudCss).toMatch(/\.hud-btn\[data-variant='quiet'\]\s*\{/);
  });

  it('输出暂停 / 健康提示 / Toast 都使用共享类，不再各写一套 .btn', () => {
    for (const file of [
      'src/lib/quick/OutputPauseNotice.svelte',
      'src/lib/quick/HudHealthNotice.svelte',
      'src/lib/quick/HudToastHost.svelte',
    ]) {
      const css = src(file);
      expect(css).toContain('class="hud-btn"');
      expect(css).not.toMatch(/class="btn"/);
      expect(css).not.toMatch(/^\s*\.btn\s*\{/m);
    }
  });
});

describe('状态点形状（票 15 / 令牌 §2.3：6px 圆角方点）', () => {
  const dotBlock = (file: string, selector: string) => {
    const css = src(file);
    const m = css.match(new RegExp(`${selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\s*\\{([^}]*)\\}`));
    expect(m, `${file} 的 ${selector}`).toBeTruthy();
    return m![1]!;
  };

  it('结论 / 权限 / 失败点：6px、圆角 2px（或等价 r-2xs 令牌），不再用全圆', () => {
    const cases: [string, string][] = [
      ['src/lib/wizard/StepFinish.svelte', '.verdict-dot'],
      ['src/lib/wizard/StepFinish.svelte', '.vmic-dot'],
      ['src/lib/wizard/StepAuthorize.svelte', '.state-dot'],
      ['src/lib/status-bar/StatusBar.svelte', '.dot'],
      ['src/lib/status/DeviceChecks.svelte', '.dot'],
      ['src/lib/panel/RunGroup.svelte', '.conclusion-dot'],
      ['src/windows/overlay/SubtitleRow.svelte', '.row-retry-dot'],
      ['src/windows/overlay/MineFixed.svelte', '.dot'],
    ];
    for (const [file, selector] of cases) {
      const body = dotBlock(file, selector);
      expect(body).toMatch(/width:\s*6px/);
      expect(body).toMatch(/height:\s*6px/);
      expect(body).toMatch(/border-radius:\s*(2px|var\(--hud-r-2xs\))/);
    }
  });

  it('顶栏「在听」用中性 ink（R15），teal 只留给译文与焦点环', () => {
    const css = src('src/windows/overlay/SubtitleTopBar.svelte');
    expect(css).toMatch(/\.status-dot\[data-tone='on'\]\s*\{[^}]*background:\s*var\(--hud-ink\)/);
    expect(css).not.toMatch(/data-tone='tr'/);
  });
});
