// 设置行（03 §0.4）：带状态片段（descriptionSnippet）的行仍要渲染生效时机后缀；
// 票 31 P2-3：此前 snippet 分支吞掉了 applies。
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import SettingRow from './SettingRow.svelte';
import SettingRowSource from './SettingRow.svelte?raw';

afterEach(cleanup);

describe('SettingRow 生效时机（票 31 P2-3）', () => {
  it('传 descriptionSnippet 后仍渲染 applies（下一句生效）', () => {
    const descriptionSnippet = createRawSnippet(() => ({
      render: () => '<span data-testid="row-snippet">说明片段</span>',
    }));
    render(SettingRow, {
      props: { title: '翻译方式', testid: 'set-row', descriptionSnippet, applies: 'next' },
    });
    expect(screen.getByTestId('row-snippet')).toHaveTextContent('说明片段');
    expect(screen.getByTestId('applies-set-row')).toHaveTextContent('下一句生效');
  });

  it('仅 description 的原有分支不变：说明与 applies 同一行', () => {
    render(SettingRow, {
      props: { title: '标题', description: '说明', testid: 'set-plain', applies: 'restart' },
    });
    expect(screen.getByTestId('applies-set-plain')).toHaveTextContent('下次启动生效');
  });

  it('没有 applies 时不出后缀', () => {
    render(SettingRow, { props: { title: '标题', description: '说明', testid: 'set-no-applies' } });
    expect(screen.queryByTestId('applies-set-no-applies')).toBeNull();
  });
});

describe('SettingRow 窄宽换行（评审 P1-6）', () => {
  it('行是内联尺寸容器，控件列带跨全行的窄容器规则与分段控件换行', () => {
    render(SettingRow, { props: { title: '模型', description: '说明', testid: 'set-narrow-row' } });
    expect(screen.getByTestId('set-narrow-row')).toBeInTheDocument();
    // jsdom 不做布局也不注入组件 CSS；按组件源码里的真实规则断言（截图才是布局证据）。
    expect(SettingRowSource).toContain('container-type: inline-size');
    expect(SettingRowSource).toMatch(/@container setting-row \(max-width: 560px\)/);
    expect(SettingRowSource).toContain('grid-column: 1 / -1');
    expect(SettingRowSource).toContain('.ptt-seg');
    expect(SettingRowSource).toContain('flex-wrap: wrap');
  });
});
