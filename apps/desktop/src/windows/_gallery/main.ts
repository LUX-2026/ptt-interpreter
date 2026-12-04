// 组件画廊：仅 vite dev 下访问 /src/windows/_gallery/index.html，用于设计走查与截图留档；不在 vite.config 的打包入口里，不进安装包。
import '../../app.css';
import { mount } from 'svelte';
import Gallery from './Gallery.svelte';

export default mount(Gallery, { target: document.getElementById('app') as HTMLElement });
