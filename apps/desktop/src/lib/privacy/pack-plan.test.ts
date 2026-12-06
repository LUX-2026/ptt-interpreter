// 安装包与模型计划（验收 41）：关于页/导出入口共用的只读展示；缺字段显示“未知”，不崩。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import PackPlanFacts from './PackPlanFacts.svelte';
import DiagExportBox, { type ExportInfo } from './DiagExportBox.svelte';
import type { PackPlanDto } from '$lib/bindings';

afterEach(cleanup);

const plan: PackPlanDto = {
  pack: 'recommended',
  plan: 'recommended',
  slots: [
    { slot: 'vad', model_id: 'vad', origin: 'bundled', status: 'ready' },
    { slot: 'tts_zh', model_id: 'tts_melo', origin: 'user', status: 'missing' },
  ],
};

describe('PackPlanFacts', () => {
  it('展示包型、计划与每槽来源/状态（bundled/user）', () => {
    render(PackPlanFacts, { plan, testid: 'pp' });
    expect(screen.getByTestId('pp-type')).toHaveTextContent('推荐包');
    expect(screen.getByTestId('pp-plan')).toHaveTextContent('推荐计划');
    expect(screen.getByTestId('pp-slot-vad')).toHaveTextContent('vad');
    expect(screen.getByTestId('pp-slot-vad')).toHaveTextContent('随包');
    expect(screen.getByTestId('pp-slot-vad')).toHaveTextContent('已就绪');
    expect(screen.getByTestId('pp-slot-tts_zh')).toHaveTextContent('用户目录');
    expect(screen.getByTestId('pp-slot-tts_zh')).toHaveTextContent('缺失');
  });

  it('字段缺失/未知：显示“未知”，不崩', () => {
    render(PackPlanFacts, { plan: null, testid: 'pp' });
    expect(screen.getByTestId('pp-type')).toHaveTextContent('未知');
    expect(screen.getByTestId('pp-plan')).toHaveTextContent('未知');
    expect(screen.queryByTestId('pp-slot-vad')).toBeNull();

    cleanup();
    render(PackPlanFacts, { plan: { pack: 'unknown', plan: 'unknown', slots: [] }, testid: 'pp' });
    expect(screen.getByTestId('pp-type')).toHaveTextContent('未知');
    expect(screen.getByTestId('pp-plan')).toHaveTextContent('未知');
  });
});

describe('DiagExportBox（导出入口）', () => {
  it('导出后显示包型/计划，缺失时不崩', async () => {
    const exporter = vi.fn(async (): Promise<ExportInfo> => ({
      path: '/tmp/同传箱诊断包-v1.0.0-t.zip',
      location: '“下载”文件夹',
      revealed: true,
      overall: 'ok',
      summary_md: '# 摘要',
      pack_plan: plan,
    }));
    render(DiagExportBox, { exporter, testid: 'dx' });
    await fireEvent.click(screen.getByTestId('dx'));
    expect(await screen.findByTestId('dx-pack-plan-type')).toHaveTextContent('推荐包');
    expect(screen.getByTestId('dx-pack-plan-slot-vad')).toHaveTextContent('vad');
  });

  it('导出结果没有 pack_plan：显示“未知”，不崩', async () => {
    const exporter = vi.fn(async (): Promise<ExportInfo> => ({
      path: '/tmp/同传箱诊断包-v1.0.0-t.zip',
      location: '“下载”文件夹',
      revealed: true,
      overall: 'warn',
      summary_md: '# 摘要',
    }));
    render(DiagExportBox, { exporter, testid: 'dx' });
    await fireEvent.click(screen.getByTestId('dx'));
    expect(await screen.findByTestId('dx-pack-plan-type')).toHaveTextContent('未知');
    expect(screen.getByTestId('dx-pack-plan-plan')).toHaveTextContent('未知');
  });
});
