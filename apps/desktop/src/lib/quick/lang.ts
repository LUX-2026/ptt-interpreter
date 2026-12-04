// 语言码 → 白话名（文案在 zh-CN.json 的 tray.lang.* / tray.lang_long.*；没有的语言原样显示代码，不留空）。
import zh from '$lib/i18n/zh-CN.json';

const d = zh as Record<string, string>;

export const langShort = (code: string): string => d[`tray.lang.${code}`] ?? code;
export const langLong = (code: string): string => d[`tray.lang_long.${code}`] ?? code;
