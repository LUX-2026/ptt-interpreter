// AI 服务设置页的数据形状与服务接口。命令与结果类型来自 bindings（tauri-specta 生成，不手改）。
import type { LlmModelsResult, LlmTestResult, LocalLlmProbe, SystemMtPrepareDto, SystemMtStatusDto } from '$lib/bindings';
import type { ConfigView } from '../types';

export type { LlmModelsResult, LlmTestResult, LocalLlmProbe, SystemMtPrepareDto, SystemMtStatusDto };

/** 翻译接口响应档位（`capability_report.translate_response`）。 */
export type TranslateResponseGrade = 'fast' | 'normal' | 'slow';

/** 「翻译接口响应」行的只读事实：本进程最近一次成功测试连接；无实测时两者皆 null（N-1143）。 */
export interface TranslateResponseInfo {
  grade: TranslateResponseGrade | null;
  firstTokenMs: number | null;
}

/** 内存能力条的三档（N-361 A2.3）。 */
export type MemoryBand = 'green' | 'yellow' | 'red';

/** 计算三色条所需的事实：总内存、实测余量（可缺）、所选本地模型参数量（十亿）。 */
export interface MemoryContext {
  memGb: number | null;
  headroomGb: number | null;
  modelSizeB: number | null;
}

/** 页面依赖的后端能力；真实实现见 `services.ts`，测试注入假实现。 */
export interface AiServices {
  /** get_config（密钥以占位回传，永不含明文）。 */
  getConfig(): Promise<ConfigView>;
  /** set_config（JSON merge patch；返回脱敏后的新配置）。 */
  patchConfig(patch: Record<string, unknown>): Promise<ConfigView>;
  /** llm_test：用该后端真翻一句固定样例句。 */
  testBackend(backend: string): Promise<LlmTestResult>;
  /** llm_list_models：按**已保存**的 kind / 地址 / Key 列模型；只读，不接受前端传入地址或 Key。 */
  listModels(backend: string): Promise<LlmModelsResult>;
  /** local_llm_probe：只检测与引导，不下载。 */
  probeLocal(kind: 'ollama' | 'lmstudio', baseUrl: string | null): Promise<LocalLlmProbe>;
  /** capability_report：翻译接口响应档位与首 token 实测（只读报告，无实测为 null）。 */
  translateResponse(): Promise<TranslateResponseInfo>;
  /** capability_report：总内存与实测余量（N-361 A2.3 三色条）；读不到返回 null。 */
  memoryInfo?(): Promise<{ memGb: number | null; headroomGb: number | null }>;
  /** system_mt_status：系统翻译语言包三态（installed / supported / unsupported）。 */
  systemMtStatus(): Promise<SystemMtStatusDto>;
  /** system_mt_prepare：下载语言包；四结果 installed / cancelled / unsupported / failed。 */
  systemMtPrepare(): Promise<SystemMtPrepareDto>;
}

/** 首页横幅所需的两个事实。 */
export interface SetupState {
  /** 引导流程是否走完（`onboarding.guided`）：决定首页「继续设置」，不拿四项地基冒充。 */
  onboardingGuided: boolean;
  aiConfigured: boolean;
}
