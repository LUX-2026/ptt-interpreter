import { fireEvent } from '@testing-library/svelte';

/** 测试辅助：给原生 <select>（SelectField / ui/native-select）选值并触发 change。 */
export async function chooseOption(select: HTMLElement, value: string): Promise<void> {
  await fireEvent.change(select, { target: { value } });
}

/** 读 <select> 当前选中项的文字。 */
export function selectedLabel(select: HTMLElement): string {
  const s = select as HTMLSelectElement;
  return s.selectedOptions[0]?.textContent?.trim() ?? '';
}
