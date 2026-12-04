#!/usr/bin/env node
// 用 Chrome DevTools Protocol 按精确 CSS 视口截图（票 64 补充）：
// macOS 的 headless Chrome 对 `--window-size` 有约 500px 的最小宽度，320 宽的面板会被裁掉右侧控件
// （开关看不见）。这里用 Emulation.setDeviceMetricsOverride 强制 CSS 视口，Page.captureScreenshot 按
// 视口裁切，不依赖窗口尺寸。
// 用法：chrome-capture.mjs <url> <宽> <高> <输出.png> [reduce]
//       [--fullpage] [--click=<选择器>]… [--scroll=<选择器>]… [--eval=<JS>]… [--wait=ms] [--settle=ms] [--dpr=N]
// 第 5 位置参 reduce = 用 CDP 模拟 prefers-reduced-motion: reduce（票 15；导航前设置，首帧即生效）。
// 新 flags：--fullpage 迭代测量 scrollHeight 后把视口拉到整页高度（上限 16000px；同时计入内部
// overflow:auto/scroll 容器——主窗口内容滚在 <main> 里，document 本身不滚；固定定位弹框仍按整页居中、
// 遮罩覆盖整页）；--click 先 scrollIntoView({block:'center'}) 再 click，点不到只打印 WARN
// 不中断；--scroll 逐项滚到可视区中间；--wait 导航后等待（默认 1500ms）；--settle 每次点击/求值后等待
// （默认 700ms）；--dpr 设备像素比（默认 1）；--eval=<JS> 在点击后执行脚本（可多次，每次后等 settle），
// 用来展开菜单、切换状态或打开没有选择器可点的界面。参数解析先排除 `--` 开头的项，再取位置参数。
// 只依赖 Node 内置模块与系统已装的 Chrome/Chromium；成功退出 0，用法错/缺 Chrome 退出 2，运行失败退出 1。
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';

const argv = process.argv.slice(2);
const positional = argv.filter((a) => !a.startsWith('--'));
const [url, wArg, hArg, out, motionArg] = positional;
const width = Number(wArg), height = Number(hArg);
const reducedMotion = motionArg === 'reduce';
const clicks = argv.filter((a) => a.startsWith('--click=')).map((a) => a.slice('--click='.length));
const scrolls = argv.filter((a) => a.startsWith('--scroll=')).map((a) => a.slice('--scroll='.length));
const evals = argv.filter((a) => a.startsWith('--eval=')).map((a) => a.slice('--eval='.length));
const fullpage = argv.includes('--fullpage');
const numberFlag = (name, fallback) => {
  const hit = argv.find((a) => a.startsWith(`--${name}=`));
  if (hit === undefined) return fallback;
  const n = Number(hit.slice(name.length + 3));
  return Number.isFinite(n) && n >= 0 ? n : NaN;
};
const wait = numberFlag('wait', 1500);
const settle = numberFlag('settle', 700);
const dpr = numberFlag('dpr', 1);
const MAX_FULLPAGE = 16000;

function usage() {
  console.error('用法：chrome-capture.mjs <url> <宽> <高> <输出.png> [reduce] [--fullpage] [--click=<选择器>]… [--scroll=<选择器>]… [--eval=<JS>]… [--wait=ms] [--settle=ms] [--dpr=N]');
}
if (!url || !Number.isFinite(width) || !Number.isFinite(height) || !out) {
  usage();
  process.exit(2);
}
if (!Number.isFinite(wait) || !Number.isFinite(settle) || !Number.isFinite(dpr) || dpr <= 0) {
  usage();
  process.exit(2);
}

function findChrome() {
  const cands = [
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/Applications/Chromium.app/Contents/MacOS/Chromium',
  ];
  for (const c of cands) if (fs.existsSync(c)) return c;
  for (const c of ['google-chrome', 'chromium', 'chromium-browser']) {
    const p = process.env.PATH.split(':').map((d) => path.join(d, c)).find((x) => fs.existsSync(x));
    if (p) return p;
  }
  console.error('没找到 Chrome/Chromium');
  process.exit(2);
}

const chrome = process.env.PTT_CHROME || findChrome();
const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'ptt-shot-'));
const portFile = path.join(profile, 'DevToolsActivePort');
const proc = spawn(chrome, [
  '--headless=new', '--disable-gpu', '--hide-scrollbars', '--no-first-run',
  '--no-default-browser-check', '--remote-debugging-port=0', `--user-data-dir=${profile}`, 'about:blank',
], { stdio: 'ignore' });
let done = false;
function cleanup(code) {
  if (done) return; done = true;
  try { proc.kill('SIGKILL'); } catch {}
  try { fs.rmSync(profile, { recursive: true, force: true }); } catch {}
  process.exit(code);
}
process.on('SIGTERM', () => cleanup(1));
process.on('SIGINT', () => cleanup(1));
// 看门狗覆盖导航等待与逐次点击的 settle，避免长等待被误杀。
const watchdogMs = Math.max(20000, 12000 + wait + settle * (clicks.length + evals.length) + (fullpage ? 4000 : 0));
setTimeout(() => { console.error('截图超时'); cleanup(1); }, watchdogMs);

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitPort() {
  for (let i = 0; i < 120; i++) {
    if (fs.existsSync(portFile)) {
      const [port] = fs.readFileSync(portFile, 'utf8').trim().split('\n');
      if (port) return Number(port);
    }
    await sleep(100);
  }
  throw new Error('DevToolsActivePort 未生成');
}

async function main() {
  const port = await waitPort();
  let targets = [];
  for (let i = 0; i < 40; i++) {
    try { targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json(); } catch {}
    if (targets.some((t) => t.type === 'page')) break;
    await sleep(100);
  }
  const target = targets.find((t) => t.type === 'page');
  if (!target) throw new Error('没有 page target');
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  let id = 0;
  const pending = new Map();
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); }
  };
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
  const send = (method, params = {}) => new Promise((res, rej) => {
    const i = ++id;
    pending.set(i, (d) => (d.error ? rej(new Error(d.error.message)) : res(d.result)));
    ws.send(JSON.stringify({ id: i, method, params }));
  });
  const evalJs = async (expression) => {
    const r = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.text || 'evaluate failed');
    return r.result?.value;
  };
  const setViewport = async (w, h) => {
    await send('Emulation.setDeviceMetricsOverride', {
      width: w, height: h, deviceScaleFactor: dpr, mobile: false,
      screenWidth: w, screenHeight: h,
    });
  };
  await send('Page.enable');
  await send('Runtime.enable');
  await setViewport(width, height);
  if (reducedMotion) {
    await send('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-reduced-motion', value: 'reduce' }],
    });
  }
  await send('Page.navigate', { url });
  for (let i = 0; i < 100; i++) {
    if (await evalJs('document.readyState') === 'complete') break;
    await sleep(100);
  }
  // 等 Svelte 挂载与 mock 配置就绪（与旧脚本的 virtual-time-budget 4s 对齐）。
  await sleep(wait);
  for (const sel of scrolls) {
    await evalJs(`document.querySelector(${JSON.stringify(sel)})?.scrollIntoView({block:'center'})`);
    await sleep(300);
  }
  for (const sel of clicks) {
    const ok = await evalJs(`(() => { const el = document.querySelector(${JSON.stringify(sel)}); if (!el) return false; el.scrollIntoView({block:'center'}); el.click(); return true; })()`);
    if (!ok) console.error(`WARN click miss: ${sel}`);
    await sleep(settle);
  }
  for (const expr of evals) {
    await evalJs(expr);
    await sleep(settle);
  }
  // 文档高度 + 内部滚动容器还差多少：主窗口 / 设置页把内容滚在 overflow-auto 容器里，
  // 只读 document.scrollHeight 会得到视口高度、截出半截页面。内部容器按「视口高度 + 溢出量」估。
  const measure = async () => await evalJs(`(() => {
    const doc = document.documentElement;
    let h = Math.max(doc.scrollHeight, document.body ? document.body.scrollHeight : 0, doc.offsetHeight);
    const viewport = window.innerHeight;
    for (const el of document.querySelectorAll('*')) {
      const cs = getComputedStyle(el);
      if (cs.overflowY !== 'auto' && cs.overflowY !== 'scroll') continue;
      const delta = el.scrollHeight - el.clientHeight;
      if (delta > 1) h = Math.max(h, viewport + delta);
    }
    return Math.ceil(h);
  })()`);
  // 整页：迭代测量 → 把视口高度拉到文档完整高度（固定定位弹框仍居中、遮罩覆盖整页）。
  let viewportHeight = height;
  if (fullpage) {
    // 先回到顶部，避免之前的 scrollIntoView 把整页截图的起始位置带偏。
    await evalJs('window.scrollTo(0,0)');
    await sleep(300);
    let h = await measure();
    for (let i = 0; i < 3; i++) {
      viewportHeight = Math.min(MAX_FULLPAGE, Math.max(height, Math.ceil(h)));
      await setViewport(width, viewportHeight);
      await sleep(400);
      const h2 = await measure();
      if (h2 <= viewportHeight) break;
      h = h2;
    }
  }
  const documentScrollHeight = await measure();
  const clipHeight = fullpage
    ? Math.max(viewportHeight, Math.min(documentScrollHeight, MAX_FULLPAGE))
    : height;
  const params = {
    format: 'png', fromSurface: true,
    clip: { x: 0, y: 0, width, height: clipHeight, scale: 1 },
  };
  if (fullpage) params.captureBeyondViewport = true;
  const shot = await send('Page.captureScreenshot', params);
  fs.writeFileSync(out, Buffer.from(shot.data, 'base64'));
  console.log(JSON.stringify({ out, width, height: clipHeight, documentScrollHeight, viewportHeight }));
  ws.close();
  cleanup(0);
}
main().catch((e) => { console.error(e.message || e); cleanup(1); });
