import fs from 'node:fs';
import path from 'node:path';
import { defineConfig, mergeConfig, type Plugin } from 'vite';
// 带 .ts 后缀：Vite 未来默认的 native config loader 不支持无扩展名相对导入。
import baseConfig from './vite.config.ts';

// 与 vite.config.ts 同写法：URL.pathname 在含空格/中文的检出路径下带百分号编码，先解码再拼路径。
const root = path.resolve(decodeURIComponent(new URL('.', import.meta.url).pathname));
const lib = decodeURIComponent(new URL('./src/lib', import.meta.url).pathname);

/**
 * 仅 ui-mock（dev serve）使用的源码解析兜底：把源码里的 `.js` 导入映射到同名 `.ts`。
 *
 * shadcn-svelte 生成组件写 `$lib/utils.js` / `$lib/components/ui/*\/index.js`，仓库里只有 `.ts`。
 * Vite 8.3.5 目前能自行把源码里的 `.js` 映射到 `.ts`；这里的兜底只覆盖它没映射或将来回归的 importer 形态。
 * 注意：本次 mock 失败的根因是 URL.pathname 的百分号编码（见 vite.config.ts），不是 `.js → .ts`。
 * 兜底只处理明确是源码的导入，且 `apply: 'serve'`，不改变生产构建：
 * - 只处理 `$lib/`、`./`、`../` 三种写法，裸导入与绝对 URL 一律放行；
 * - 只看目标 `.ts` 存在、且同名 `.js` 不存在时才改写（真实 `.js` 优先）；
 * - 跳过 `node_modules`、`.vite` 与虚拟模块，解析结果必须落在项目根内。
 */
function sourceJsToTs(): Plugin {
  return {
    name: 'ptt-ui-mock:source-js-to-ts',
    apply: 'serve',
    enforce: 'pre',
    resolveId(source, importer) {
      if (!source.endsWith('.js') || !importer) return null;
      const importerPath = importer.split('?')[0] ?? '';
      if (!importerPath || importerPath.startsWith('\0')) return null;
      if (importerPath.includes(`${path.sep}node_modules${path.sep}`)) return null;
      if (importerPath.includes(`${path.sep}.vite${path.sep}`)) return null;

      let target: string;
      if (source.startsWith('$lib/')) {
        target = path.join(lib, source.slice('$lib/'.length));
      } else if (source.startsWith('./') || source.startsWith('../')) {
        target = path.resolve(path.dirname(importerPath), source);
      } else {
        return null;
      }

      const rel = path.relative(root, target);
      if (!rel || rel.startsWith('..') || path.isAbsolute(rel)) return null;
      const segments = rel.split(path.sep);
      if (segments.includes('node_modules') || segments.includes('.vite')) return null;

      if (fs.existsSync(target)) return null;
      const ts = `${target.slice(0, -'.js'.length)}.ts`;
      return fs.existsSync(ts) ? ts : null;
    },
  };
}

// ui-mock.sh 专用配置：继承主配置（alias / 插件 / build 输入），只在 dev serve 时加源码解析兜底。
// 生产构建仍走 vite.config.ts，行为不变。
export default mergeConfig(
  baseConfig,
  defineConfig({
    plugins: [sourceJsToTs()],
  }),
);
