import { defineConfig } from 'vitest/config';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import tailwindcss from '@tailwindcss/vite';

// 检出路径含空格/中文时 URL.pathname 会保留百分号编码（UI优化 → UI%E4%BC%98%E5%8C%96），
// $lib 别名与打包入口会指向不存在的路径，dev/vitest 报 Failed to resolve import "$lib/..."。
const lib = decodeURIComponent(new URL('./src/lib', import.meta.url).pathname);
const windows = ['main', 'overlay', 'wizard', 'panel', 'close-hint'];

export default defineConfig({
  plugins: [tailwindcss(), svelte()],
  resolve: { alias: { $lib: lib }, conditions: ['browser'] },
  clearScreen: false,
  // fs.allow 放开到仓库根：语言表漂移测试要把 spec/languages.json 当文本读进来（仅开发/测试服务器，不进打包）。
  server: { port: 1420, strictPort: true, fs: { allow: ['../..'] } },
  build: {
    target: 'safari16',
    outDir: 'dist',
    rollupOptions: {
      input: Object.fromEntries(
        windows.map((w) => [
          w,
          decodeURIComponent(new URL(`./src/windows/${w}/index.html`, import.meta.url).pathname),
        ]),
      ),
    },
  },
  test: {
    environment: 'jsdom',
    // 默认 5000ms 在并行编译/高负载下会假红（MainSubpages×2、hotwords.settings，单跑全绿）；
    // 只放宽超时，不改任何断言阈值。若某用例本身真慢，按用例单独报告而不是再抬这个值。
    testTimeout: 10000,
    // vmThreads：每个测试文件仍隔离，但 jsdom 环境按 worker 复用，全量约 12.5s→5.3s（PROCESS-IMPROVEMENT P-23）；个别测试若因共享内置对象出怪问题，改回 'forks'。
    pool: 'vmThreads',
    include: ['src/**/*.test.ts'],
    setupFiles: ['./src/test-setup.ts'],
  },
});
