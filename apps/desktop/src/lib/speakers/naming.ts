// 说话人显示名的唯一取名入口（票 26）：界面（字幕窗）、记录（历史逐句）、导出三处都调用这里。
// 优先级与后端 `crates/diar/src/naming.rs::resolve_name` 完全一致：
//   用户命名（user）> 声纹匹配（profile）> 本场自动称呼 / 模型猜测（guess）。
// 空白名视为没有；guess 是最后一层的“可辨认的默认称呼”（如「发言人 N」「对方」），不是已确认的名字。

export type NameSource = 'user' | 'profile' | 'guess';

export interface ResolvedName {
  name: string;
  source: NameSource;
}

function pick(value: string | null | undefined, source: NameSource): ResolvedName | null {
  const name = value?.trim();
  return name ? { name, source } : null;
}

/** 按 user → profile → guess 取第一个非空名字；全空返回 `null`。 */
export function resolveName(
  user?: string | null,
  profile?: string | null,
  guess?: string | null,
): ResolvedName | null {
  return pick(user, 'user') ?? pick(profile, 'profile') ?? pick(guess, 'guess');
}
