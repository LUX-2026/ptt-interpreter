// 逐个订阅事件；任何一个失败就把已订阅的全部取消再抛出，避免半截订阅泄漏（Promise.all 做不到这一点）。
export async function subscribeAll(subs: Array<() => Promise<() => void>>): Promise<() => void> {
  const done: Array<() => void> = [];
  const undo = () => {
    for (const u of done.splice(0)) {
      try {
        u();
      } catch {
        // 取消订阅本身出错：忽略，继续回收其余的
      }
    }
  };
  try {
    for (const sub of subs) done.push(await sub());
  } catch (e) {
    undo();
    throw e;
  }
  return undo;
}
