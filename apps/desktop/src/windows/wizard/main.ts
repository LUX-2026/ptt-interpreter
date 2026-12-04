import { realModelsServices } from '$lib/settings/models/services';
import { realWizardServices } from '$lib/wizard/realServices';
import { mountApp } from '../mount';
import WizardWindow from './WizardWindow.svelte';

// 向导接真实命令（T-0052a）；组件默认值仍是“还没准备好”，测试注入假服务。
// 模型供给（必需模型自动备齐、可选大模型下载）接 `realModelsServices`（波 5 P1）。
export default mountApp(WizardWindow, { services: realWizardServices, modelsSupply: realModelsServices });
