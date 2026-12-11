// 票 10：HUD 背景色的唯一 TS 声明 = styles/hud.css 的 --hud-bg 同值。
// CSS 无法 import TS，Vitest 又会把 `?raw` 的 CSS 清空（见 wcag-contrast.d.ts），
// 所以运行时不在代码里读 CSS：由 hud-bg.test.ts 读磁盘守护两边一致，改值必须同改两者。
// appearance.ts（对比度计算 / 内联面板底）与 HudSurface（透明度覆盖）都引用本常量，不再各写一份。
export const HUD_BG_RGB = [12, 18, 20] as const;
