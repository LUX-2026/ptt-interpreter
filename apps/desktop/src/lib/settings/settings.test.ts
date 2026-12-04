import zh from '$lib/i18n/zh-CN.json';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import PresetBar from './PresetBar.svelte';
import BackupPanel from './BackupPanel.svelte';
import { IpcError } from '$lib/ipc';
import { readOnlyBannerText, setReadOnlyInfo } from '$lib/read-only';
import {
  aiSource,
  changeText,
  clampFontSize,
  currentPreset,
  getPath,
  importNotes,
  MAX_DIFF_LINES,
  presetToast,
} from './logic';
import { type ConfigView, type ImportOutcome, type PresetApplied } from './types';

afterEach(() => {
  cleanup();
  setReadOnlyInfo(null);
});

const cfg = (over: Record<string, unknown> = {}): ConfigView => ({
  preset: 'careful',
  lang: { peer: 'en', mine: 'zh' },
  subtitle: { font_size: 20, mode: 'overlay' },
  llm: { tasks: { translate: { mode: 'cloud' } } },
  hotkeys: { hold: 'Ctrl+Alt+Return', toggle_overlay: 'Ctrl+Alt+S', pause_listen: 'Ctrl+Alt+P' },
  ...over,
});

describe('settings 逻辑', () => {
  it('取值与预设判定：未知/缺失按自定义', () => {
    expect(getPath(cfg(), 'subtitle.font_size')).toBe(20);
    expect(getPath(cfg(), 'a.b.c')).toBeUndefined();
    expect(getPath(null, 'a')).toBeUndefined();
    expect(currentPreset(cfg({ preset: 'fast' }))).toBe('fast');
    expect(currentPreset(cfg({ preset: 'custom' }))).toBe('custom');
    expect(currentPreset(cfg({ preset: 'weird' }))).toBe('custom');
    expect(currentPreset(null)).toBe('custom');
  });

  it('AI 来源摘要读翻译任务模式', () => {
    expect(aiSource(cfg())).toBe('cloud');
    expect(aiSource(cfg({ llm: { tasks: { translate: { mode: 'local' } } } }))).toBe('local');
    expect(aiSource(cfg({ llm: { tasks: { translate: { mode: 'primary_fallback' } } } }))).toBe('both');
    expect(aiSource({})).toBe('unknown');
  });

  it('字幕大小夹到 12–48，非数字回最小值', () => {
    expect(clampFontSize(5)).toBe(12);
    expect(clampFontSize(99)).toBe(48);
    expect(clampFontSize(20.4)).toBe(20);
    expect(clampFontSize(Number.NaN)).toBe(12);
  });

  it('预设提示：前 3 项差异 + 余量；无变化给另一句', () => {
    const changes = [
      { key: 'listen.voice', before: false, after: true },
      { key: 'speak.trigger', before: 'hold', after: 'off' },
      { key: 'speak.confirm', before: true, after: false },
      { key: 'speak.output', before: 'voice', after: 'subtitle' },
    ];
    const toast = presetToast('listen_voice', changes);
    expect(toast.message).toBe('已切换到「听+朗读」· 下一句生效');
    expect(toast.lines).toHaveLength(MAX_DIFF_LINES);
    expect(toast.lines[0]).toBe('听译文：关 → 开');
    expect(toast.lines[2]).toBe('发送前确认：开 → 关');
    expect(toast.more).toBe(1);
    expect(changeText(changes[2]!)).toBe('发送前确认：开 → 关');
    expect(presetToast('careful', []).message).toBe('已经是「稳妥发言」，没有需要改的。');
  });

  it('导入成功提示：迁移、忽略密钥、缺 Key 的后端', () => {
    const base: Extract<ImportOutcome, { kind: 'applied' }> = {
      kind: 'applied',
      config: {},
      migrated_from: null,
      secrets_ignored: false,
      needs_key: [],
    };
    expect(importNotes({ ...base })).toEqual(['已导入设置。']);
    const all = importNotes({ ...base, migrated_from: 1, secrets_ignored: true, needs_key: ['a', 'b'] });
    expect(all).toHaveLength(4);
    expect(all[3]).toContain('a、b');
  });

  it('settings 文案：一句白话，无错误码与术语表外词', () => {
    const banned = ['E_', '穿透', 'ON AIR', '档位', 'schema'];
    const mine = Object.entries(zh).filter(([k]) => k.startsWith('settings.'));
    expect(mine.length).toBeGreaterThan(40);
    for (const [k, v] of mine) {
      for (const b of banned) expect(v, `${k} 含 ${b}`).not.toContain(b);
    }
  });
});


describe('settings 预设', () => {
  const applied = (id: string): PresetApplied => ({
    config: cfg({ preset: id }),
    changes: [{ key: 'speak.confirm', before: true, after: false }],
  });

  it('点预设：即时反馈提示与差异，胶囊高亮跟着变', async () => {
    const onApply = vi.fn(async (id: string) => applied(id));
    // 票 16：预设条不再挂在高级设置的「其他」分区；组件自身行为不变（挂载处由上层决定）。
    const { rerender } = render(PresetBar, { props: { config: cfg(), onApply } });
    expect(screen.getByTestId('preset-careful')).toHaveAttribute('aria-pressed', 'true');
    await fireEvent.click(screen.getByTestId('preset-fast'));
    await waitFor(() => expect(screen.getByTestId('preset-toast')).toHaveTextContent('已切换到「快速发言」'));
    expect(onApply).toHaveBeenCalledWith('fast');
    expect(screen.getByTestId('preset-toast')).toHaveTextContent('发送前确认：开 → 关');
    // 上层收下新配置后，胶囊高亮跟着变。
    await rerender({ config: applied('fast').config, onApply });
    expect(screen.getByTestId('preset-fast')).toHaveAttribute('aria-pressed', 'true');
    expect(screen.getByTestId('preset-careful')).toHaveAttribute('aria-pressed', 'false');
  });

  it('自定义是只读状态标签：配置为 custom 时亮起且没有胶囊高亮', () => {
    render(PresetBar, { props: { config: cfg({ preset: 'custom' }) } });
    expect(screen.getByTestId('preset-custom')).toHaveAttribute('data-active', 'true');
    expect(screen.getByTestId('preset-custom').tagName).toBe('SPAN');
    for (const id of ['subtitle_only', 'listen_voice', 'careful', 'fast']) {
      expect(screen.getByTestId(`preset-${id}`)).toHaveAttribute('aria-pressed', 'false');
    }
    expect(screen.getByTestId('preset-custom-hint')).toBeInTheDocument();
  });

  it('后端未接线/失败：一句白话，不暴露错误码', async () => {
    render(PresetBar, { props: { config: cfg() } });
    await fireEvent.click(screen.getByTestId('preset-fast'));
    expect(screen.getByTestId('preset-error')).toHaveTextContent(zh['common.not_ready']);
    cleanup();
    const onApply = vi.fn(async () => {
      throw new Error('E_INTERNAL boom');
    });
    render(PresetBar, { props: { config: cfg(), onApply } });
    await fireEvent.click(screen.getByTestId('preset-fast'));
    await waitFor(() => expect(screen.getByTestId('preset-error')).toHaveTextContent(zh['settings.preset.failed']));
    expect(screen.getByTestId('preset-error').textContent).not.toContain('E_');
  });
});

describe('settings 备份与恢复', () => {
  const file = (text: string) => new File([text], 'ptt-settings.json', { type: 'application/json' });

  it('导出：拿到文本并触发保存；未接线给提示', async () => {
    const onExport = vi.fn(async () => '{"schema_version":2}');
    const create = vi.fn(() => 'blob:x');
    const revoke = vi.fn();
    Object.assign(URL, { createObjectURL: create, revokeObjectURL: revoke });
    render(BackupPanel, { props: { onExport } });
    await fireEvent.click(screen.getByTestId('backup-export'));
    await waitFor(() => expect(screen.getByTestId('backup-notes')).toHaveTextContent(zh['settings.backup.export_done']));
    expect(onExport).toHaveBeenCalledOnce();
    expect(create).toHaveBeenCalledOnce();
    cleanup();
    render(BackupPanel);
    await fireEvent.click(screen.getByTestId('backup-export'));
    expect(screen.getByTestId('backup-error')).toHaveTextContent(zh['common.not_ready']);
  });

  it('导入失败：逐条列出原因，不把新配置交给上层', async () => {
    const onImport = vi.fn(
      async (): Promise<ImportOutcome> => ({
        kind: 'rejected',
        issues: [
          { path: 'speak.max_record_s', message: '“speak.max_record_s”的值太大，不能大于 120。' },
          { path: 'x', message: '“x”不是本软件的设置项（可能来自别的软件或更新的版本）。' },
        ],
        truncated: true,
      }),
    );
    const onConfig = vi.fn();
    render(BackupPanel, { props: { onImport, onConfig } });
    await fireEvent.change(screen.getByTestId('backup-file'), { target: { files: [file('{}')] } });
    await waitFor(() => expect(screen.getByTestId('backup-issues')).toBeInTheDocument());
    const box = screen.getByTestId('backup-issues');
    expect(within(box).getAllByRole('listitem')).toHaveLength(2);
    expect(box).toHaveTextContent(zh['settings.backup.import_rejected']);
    expect(box).toHaveTextContent(zh['settings.backup.import_truncated']);
    expect(onImport).toHaveBeenCalledWith('{}');
    expect(onConfig).not.toHaveBeenCalled();
  });

  it('导入成功：显示提示并把新配置交给上层', async () => {
    const next = cfg({ preset: 'fast' });
    const onImport = vi.fn(
      async (): Promise<ImportOutcome> => ({
        kind: 'applied',
        config: next,
        migrated_from: 1,
        secrets_ignored: true,
        needs_key: ['deepseek'],
      }),
    );
    const onConfig = vi.fn();
    render(BackupPanel, { props: { onImport, onConfig } });
    await fireEvent.change(screen.getByTestId('backup-file'), { target: { files: [file('{}')] } });
    await waitFor(() => expect(onConfig).toHaveBeenCalledWith(next));
    const notes = screen.getByTestId('backup-notes');
    expect(notes).toHaveTextContent(zh['settings.backup.import_ok']);
    expect(notes).toHaveTextContent('deepseek');
    expect(screen.queryByTestId('backup-issues')).toBeNull();
  });

  it('恢复推荐设置：先二次确认，取消不调用，确定才调用', async () => {
    const next = cfg();
    const onRestore = vi.fn(async () => next);
    const onConfig = vi.fn();
    render(BackupPanel, { props: { onRestore, onConfig } });
    await fireEvent.click(screen.getByTestId('backup-restore'));
    expect(screen.getByTestId('backup-restore-confirm')).toHaveTextContent('Key、云端方案与听源、历史、热词');
    // 语言与界面设置保持不变，二次确认不能再写“回到默认”。
    expect(screen.getByTestId('backup-restore-confirm')).toHaveTextContent('语言、界面');
    expect(screen.getByTestId('backup-restore-confirm')).not.toHaveTextContent('回到默认');
    expect(zh['settings.backup.restore.desc']).toContain('语言、界面');
    expect(zh['settings.backup.restore.desc']).toContain('云端听源');
    expect(zh['settings.backup.restore.desc']).not.toContain('回到默认');
    await fireEvent.click(screen.getByTestId('backup-restore-no'));
    expect(onRestore).not.toHaveBeenCalled();
    expect(screen.getByTestId('backup-restore')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('backup-restore'));
    await fireEvent.click(screen.getByTestId('backup-restore-yes'));
    await waitFor(() => expect(onRestore).toHaveBeenCalledOnce());
    await waitFor(() => expect(onConfig).toHaveBeenCalledWith(next));
    expect(screen.getByTestId('backup-notes')).toHaveTextContent(zh['settings.backup.restore_done']);
  });

  it('只读下导入被拒：显示与横幅同一条原因，不显示通用失败', async () => {
    setReadOnlyInfo({ reason: 'newer_version', found: 99 });
    const err = new IpcError({ code: 'E_INTERNAL', user_message: '导入失败，请重试。', buttons: [], retryable: false, detail: 'config_read_only' });
    const onImport = vi.fn(async (): Promise<ImportOutcome> => {
      throw err;
    });
    render(BackupPanel, { props: { onImport } });
    await fireEvent.change(screen.getByTestId('backup-file'), { target: { files: [file('{}')] } });
    await waitFor(() => expect(screen.getByTestId('backup-error')).toHaveTextContent(readOnlyBannerText('newer_version')));
    expect(screen.getByTestId('backup-error')).not.toHaveTextContent(zh['settings.backup.import_read_failed']);
    expect(screen.getByTestId('backup-error')).not.toHaveTextContent('导入失败，请重试。');
  });

  it('只读下恢复默认被拒：显示与横幅同一条原因', async () => {
    setReadOnlyInfo({ reason: 'migration_failed', found: 13 });
    const onRestore = vi.fn(async (): Promise<ConfigView> => {
      throw new IpcError({ code: 'E_INTERNAL', user_message: '恢复失败，请重试。', buttons: [], retryable: false, detail: 'config_read_only' });
    });
    render(BackupPanel, { props: { onRestore } });
    await fireEvent.click(screen.getByTestId('backup-restore'));
    await fireEvent.click(screen.getByTestId('backup-restore-yes'));
    await waitFor(() => expect(screen.getByTestId('backup-error')).toHaveTextContent(readOnlyBannerText('migration_failed')));
    expect(screen.getByTestId('backup-error')).not.toHaveTextContent(zh['settings.backup.restore_failed']);
    expect(screen.getByTestId('backup-error')).not.toHaveTextContent('恢复失败，请重试。');
  });

  it('非只读错误行为不变：恢复失败仍显示原有通用句', async () => {
    setReadOnlyInfo({ reason: 'newer_version' });
    const onRestore = vi.fn(async (): Promise<ConfigView> => {
      throw new Error('boom');
    });
    render(BackupPanel, { props: { onRestore } });
    await fireEvent.click(screen.getByTestId('backup-restore'));
    await fireEvent.click(screen.getByTestId('backup-restore-yes'));
    await waitFor(() => expect(screen.getByTestId('backup-error')).toHaveTextContent(zh['settings.backup.restore_failed']));
    expect(screen.getByTestId('backup-error')).not.toHaveTextContent(readOnlyBannerText('newer_version'));
  });

  it('恢复推荐成功后把新配置交给上层（组件级）', async () => {
    const next = cfg({ preset: 'subtitle_only' });
    const onRestore = vi.fn(async () => next);
    const onConfig = vi.fn();
    render(BackupPanel, { props: { onRestore, onConfig } });
    await fireEvent.click(screen.getByTestId('backup-restore'));
    await fireEvent.click(screen.getByTestId('backup-restore-yes'));
    await waitFor(() => expect(onConfig).toHaveBeenCalledWith(next));
  });
});
