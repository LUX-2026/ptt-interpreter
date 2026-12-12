import { test } from '@playwright/test';
import { ALL_SIZES, DEFAULT_SIZES, isKnownWindow, parseNames, pickShots, SHOTS } from './shots-data';
import { revealShot } from './shot-actions';

// 快环几何断言：同一批窗口/场景/视口在截图前先拦溢出、截断、出界与控件重叠。
// 只由 scripts/ui-shots-fast.sh 触发（PTT_GEOM=1）；失败即红，错误里给出场景与违规元素。
// 判定口径（宁窄勿假阳）：
//   - 页面与各滚动容器不得横向滚动；
//   - 交互控件不得左右出界；不在滚动区里的控件不得上下出界；
//   - 直接带文字的元素不得在 overflow:visible 下横向溢出（截断的前兆）；
//   - 两个可见文字块不得互相覆盖超过较小者的 50%（父子嵌套不算）。
const enabled = process.env.PTT_GEOM === '1';

if (enabled) {
  const windows = parseNames(process.env.PTT_GEOM_WINDOWS || 'main,panel,wizard,overlay');
  for (const name of windows) {
    if (!isKnownWindow(name)) throw new Error(`未知窗口：${name}（可选：${Object.keys(SHOTS).join(', ')}）`);
  }
  const only = parseNames(process.env.PTT_GEOM_NAMES);
  const sizes = process.env.PTT_GEOM_ALL_SIZES === '1' ? ALL_SIZES : DEFAULT_SIZES;

  type Violation = { kind: string; selector: string; detail: string };

  async function collectViolations(
    page: import('@playwright/test').Page,
    fixedHeight: boolean,
  ): Promise<Violation[]> {
    return page.evaluate((checkPageHeight) => {
      const out: { kind: string; selector: string; detail: string }[] = [];
      const describe = (el: Element): string => {
        const id = el.getAttribute('data-testid');
        if (id) return `[data-testid="${id}"]`;
        const cls = (el.getAttribute('class') || '')
          .split(/\s+/)
          .filter((c) => c && !c.startsWith('svelte-'))
          .slice(0, 3)
          .join('.');
        return `${el.tagName.toLowerCase()}${cls ? `.${cls}` : ''}`;
      };
      const hasScrollableAncestor = (el: Element): boolean => {
        let n = el.parentElement;
        while (n) {
          const cs = getComputedStyle(n);
          if (
            (cs.overflowY === 'auto' || cs.overflowY === 'scroll') &&
            n.scrollHeight > n.clientHeight + 1
          ) {
            return true;
          }
          n = n.parentElement;
        }
        return false;
      };
      const textOf = (el: Element): string =>
        Array.from(el.childNodes)
          .filter((n) => n.nodeType === Node.TEXT_NODE)
          .map((n) => n.textContent || '')
          .join('')
          .trim();

      // 1. 页面本身不滚动。
      const root = document.scrollingElement;
      if (root) {
        if (root.scrollWidth > root.clientWidth + 1) {
          out.push({
            kind: 'page-x-scroll',
            selector: 'html',
            detail: `scrollWidth ${root.scrollWidth} > clientWidth ${root.clientWidth}`,
          });
        }
        if (checkPageHeight && root.scrollHeight > root.clientHeight + 1) {
          out.push({
            kind: 'page-y-scroll',
            selector: 'html',
            detail: `scrollHeight ${root.scrollHeight} > clientHeight ${root.clientHeight}`,
          });
        }
      }

      const viewportWidth = window.innerWidth;
      const viewportHeight = window.innerHeight;
      // 折叠 <details> 的内容仍有布局矩形但不对用户渲染；第一个 <summary> 始终显示，不算隐藏。
      const hiddenByClosedDetails = (el: Element): boolean => {
        let n: Element | null = el;
        while (n) {
          if (n.tagName === 'DETAILS' && !(n as HTMLDetailsElement).open) {
            const summary = n.querySelector(':scope > summary');
            if (!summary || !summary.contains(el)) return true;
          }
          n = n.parentElement;
        }
        return false;
      };
      const visible = (el: Element): boolean => {
        if (hiddenByClosedDetails(el)) return false;
        const cs = getComputedStyle(el);
        if (cs.display === 'none' || cs.visibility === 'hidden' || Number(cs.opacity) === 0) return false;
        const r = el.getBoundingClientRect();
        return r.width > 1 && r.height > 1;
      };

      const interactive = 'button, a[href], input, select, textarea, [role="switch"], [role="radio"], [role="checkbox"]';
      const controls = Array.from(document.querySelectorAll<HTMLElement>(interactive)).filter(
        (el) =>
          visible(el) &&
          !el.matches('[disabled], [aria-hidden="true"]') &&
          !el.closest('[inert], [aria-hidden="true"]'),
      );

      // 2. 滚动容器不得横向滚动。
      for (const el of Array.from(document.querySelectorAll<HTMLElement>('*'))) {
        const cs = getComputedStyle(el);
        if ((cs.overflowX === 'auto' || cs.overflowX === 'scroll') && el.scrollWidth > el.clientWidth + 1) {
          out.push({
            kind: 'container-x-scroll',
            selector: describe(el),
            detail: `scrollWidth ${el.scrollWidth} > clientWidth ${el.clientWidth}`,
          });
        }
      }

      // 3. 交互控件出界。
      for (const el of controls) {
        const r = el.getBoundingClientRect();
        if (r.left < -0.5 || r.right > viewportWidth + 0.5) {
          out.push({
            kind: 'control-out-of-bounds-x',
            selector: describe(el),
            detail: `x ${r.left.toFixed(1)}..${r.right.toFixed(1)} outside 0..${viewportWidth}`,
          });
        }
        if (checkPageHeight && !hasScrollableAncestor(el) && (r.top < -0.5 || r.bottom > viewportHeight + 0.5)) {
          out.push({
            kind: 'control-out-of-bounds-y',
            selector: describe(el),
            detail: `y ${r.top.toFixed(1)}..${r.bottom.toFixed(1)} outside 0..${viewportHeight}`,
          });
        }
      }

      // 4. 直接带文字、未设置截断样式的元素不得横向溢出。
      for (const el of Array.from(document.querySelectorAll<HTMLElement>('*'))) {
        if (!textOf(el)) continue;
        const bounds = el.getBoundingClientRect();
        if (bounds.width <= 1 || bounds.height <= 1) continue;
        const cs = getComputedStyle(el);
        if (cs.textOverflow === 'ellipsis') continue;
        // 行内元素的 clientWidth 恒为 0，scrollWidth 比较不成立。
        if (cs.display === 'inline') continue;
        if (['hidden', 'auto', 'scroll', 'clip'].includes(cs.overflowX)) continue;
        if (cs.display === 'none' || cs.visibility === 'hidden') continue;
        if (el.scrollWidth > el.clientWidth + 1) {
          out.push({
            kind: 'text-overflow',
            selector: describe(el),
            detail: `scrollWidth ${el.scrollWidth} > clientWidth ${el.clientWidth}`,
          });
        }
      }

      // 滚动区里被裁掉的部分不算可见；重叠与出界都按裁剪后的矩形判定。
      const clipRect = (el: Element): DOMRect | null => {
        const r = el.getBoundingClientRect();
        let left = r.left;
        let top = r.top;
        let right = r.right;
        let bottom = r.bottom;
        let n = el.parentElement;
        while (n) {
          const cs = getComputedStyle(n);
          if (['auto', 'scroll', 'hidden', 'clip'].includes(cs.overflowY) || ['auto', 'scroll', 'hidden', 'clip'].includes(cs.overflowX)) {
            const nr = n.getBoundingClientRect();
            left = Math.max(left, nr.left + n.clientLeft);
            top = Math.max(top, nr.top + n.clientTop);
            right = Math.min(right, nr.left + n.clientLeft + n.clientWidth);
            bottom = Math.min(bottom, nr.top + n.clientTop + n.clientHeight);
          }
          n = n.parentElement;
        }
        if (right <= left || bottom <= top) return null;
        return new DOMRect(left, top, right - left, bottom - top);
      };

      // 5. 可见文字互相覆盖（按钮上的图标不算；父子嵌套不算）。
      const textBlocks = Array.from(document.querySelectorAll<HTMLElement>('*')).filter((el) => {
        if (hiddenByClosedDetails(el)) return false;
        const t = textOf(el);
        if (!t) return false;
        const r = el.getBoundingClientRect();
        if (r.width <= 1 || r.height <= 1) return false;
        const cs = getComputedStyle(el);
        return cs.display !== 'none' && cs.visibility !== 'hidden' && Number(cs.opacity) !== 0;
      });
      for (let i = 0; i < textBlocks.length; i += 1) {
        for (let j = i + 1; j < textBlocks.length; j += 1) {
          const a = textBlocks[i];
          const b = textBlocks[j];
          if (a.contains(b) || b.contains(a)) continue;
          // 模态对话框/弹出层盖在页面文字上是设计行为；只豁免真实的浮层根节点，
          // 普通定位（absolute/fixed）的兄弟控件仍要互相比对。
          const OVERLAY = '[role="dialog"], [aria-modal="true"], [role="alertdialog"], [role="menu"], [role="listbox"], [role="tooltip"]';
          const layerOf = (el: Element): Element | null => el.closest(OVERLAY);
          const la = layerOf(a);
          const lb = layerOf(b);
          if (la !== lb) continue;
          const ra = clipRect(a);
          const rb = clipRect(b);
          if (!ra || !rb) continue;
          const w = Math.min(ra.right, rb.right) - Math.max(ra.left, rb.left);
          const h = Math.min(ra.bottom, rb.bottom) - Math.max(ra.top, rb.top);
          if (w <= 0 || h <= 0) continue;
          const overlap = w * h;
          const smaller = Math.min(ra.width * ra.height, rb.width * rb.height);
          if (smaller > 0 && overlap / smaller > 0.5) {
            out.push({
              kind: 'text-overlap',
              selector: `${describe(a)} + ${describe(b)}`,
              detail: `${Math.round((overlap / smaller) * 100)}% of the smaller text block overlaps`,
            });
          }
        }
      }
      return out.slice(0, 50);
    }, fixedHeight);
  }

  test.describe.configure({ timeout: 600_000 });

  for (const name of windows) {
    test(`@geometry ${name}`, async ({ page }) => {
      const shots = pickShots(name, only);
      for (const [width, height] of sizes[name] ?? DEFAULT_SIZES.main) {
        await page.setViewportSize({ width, height });
        for (const shot of shots) {
          await page.goto(`/src/windows/${name}/index.html?mock=1${shot.query}`);
          await page.waitForTimeout(1600);
          await revealShot(page, shot);
          // 面板高度随内容自适应（窗口 setSize 上限 = 屏幕可用高 − 48），640 只是默认值，
          // 不按固定高度判纵向出界；横向、截断与重叠仍然判定。
          const violations = await collectViolations(page, name !== 'panel');
          if (violations.length > 0) {
            const label = `${name}/${shot.name} @ ${width}x${height}`;
            throw new Error(
              `${label}: ${violations.length} geometry violation(s)\n` +
                violations.map((v) => `  [${v.kind}] ${v.selector}: ${v.detail}`).join('\n'),
            );
          }
        }
      }
    });
  }
}
