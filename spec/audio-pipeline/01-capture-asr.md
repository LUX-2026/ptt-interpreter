# 音频管线与背压规则 v1（开发直接照做；键名见 config.schema.json 的 `audio.*`、`pipeline.*`、`listen.*`）·采集、VAD、识别后处理、背压、重叠说话、说话输入

> 主题：采集、VAD、识别后处理、背压、重叠说话、说话输入｜条数：6

## 1. 采集 → 识别输入（旁听链路）
1. Core Audio tap 给出设备原生格式（通常 48kHz 立体声 f32）。下混：`mono = (L+R)/2`。
2. 重采样到 16kHz：rubato 5.0.1 **`Fft::<f32>::new(设备采样率, 16000, chunk_size=设备采样率/50(20ms), nbr_channels=1, FixedSync::Input)`**（同步 FFT 重采样，`output_delay()` 约 3ms；调用方不手写重采样）。选 `Fft` 而非 `Async` sinc 的理由：采样率对固定且为有理比（48k→16k=3:1、44.1k→16k=441:160），同步重采样无插值误差、无相位漂移、输出长度精确 = `round(总输入 × 16000/设备率)`，延迟仅半个 FFT 块；`Async` sinc 为可变比例（时钟漂移补偿）设计，延迟与 CPU 更高，这里用不到。要求：①重采样器持久（每个麦克风/系统声音帧调用都不得重建或把相位归零），一段话开始时 `reset()`、结束时补零冲刷（`finish`，裁掉起始延迟、裁到精确长度）；②rubato 要求定长块，封装内置块缓冲，调用方可喂任意长度；③输入输出用 `audioadapter-buffers` 的 `InterleavedSlice`（单声道），缓冲在构造时预分配；④设备采样率变化时重建；⑤同率直通。封装位置：app 发言链路 `speak/audio.rs::StreamResampler`（麦克风→16k、TTS→设备率），platform-macos `vmic_logic::PcmResampler`（24k s16→设备率交错 f32，输出硬限幅 [-1,1]；写完一句调用 `VmicWriter::flush()`）。旁听链路（系统声音→16k）接入时同法。
3. 环形缓冲保留最近 30s（f32 mono 16k），所有下游（VAD、嵌入、草稿通道）读同一份，不拷贝多次。
4. 旁听链路**永不降噪**（降噪只在"我说"麦克风链路且 `perf.denoise=true` 时用 webrtc NS）。

### 1a. 采集空闲与故障
- **没有输出流时 tap 不来帧是正常现象**，不是故障。`SystemMix` 来源下，超过 `DATA_TIMEOUT`（5s）没有 IOProc 回调/帧 → 发 `CaptureEvent::Idle`，**保持 tap 打开、不重建、不退避、不放弃**；再次来帧即自动退出空闲。禁止因此报采集失败或触发重连退避。
- `Mic` 来源沿用原语义：录音期间 5s 无数据 = 故障，按 1/2/4s 退避重建。退避用尽**不永久放弃**：转每 `SLOW_RETRY`(30s) 一次的慢轮询，避免无限快重试耗电/刷日志；进入退化时**只发一次** `Snapshot`（上层据此显示“采集暂时失败、正在自动重试”，**不得据此停止采集**，`last_error` 可读）；慢轮询重新打开成功时发一次 `Recovered`（上层清除该提示、采集继续），并清 `last_error`、回到 1s 起步。设备变化立即重建。慢轮询的等待可取消：`stop`/退出立即醒，不多等一轮。
- **全零帧**（有帧但样本全 0）= 无输出流静音、系统输出被静音，或“系统音频录制”权限无效。自启动起持续全零 5s 发 `PermissionLost`（疑似权限缺失，UI 回读权限状态二次确认）；曾有信号后持续全零 3s 发 `Silence`（输出静音，不当作故障）。
- **真正故障**只有：设备变化重建失败、打开 tap 失败且退避用尽（转慢轮询并发 `Snapshot`，“暂时失败、正在自动重试”）、权限被拒。`Snapshot` 与 `Recovered` 都必须被旁听 actor 显式处理，不得静默忽略。**终止采集的只有用户暂停、会话结束、权限被拒**；退避用尽本身不是终止条件。
- **孤儿 worker 的归还**：`start` 超时（`start_timeout`）时 worker 线程不丢弃，而是存进 `orphan` 句柄；下次 `start` 先 reap 已结束的孤儿，backend 还没归还则最多再等 `start_timeout`，仍无则返回 busy 错误（`capture backend busy`）。孤儿线程退出时归还 backend，因此不会永久 busy、也不泄漏线程。
- 健康分类（`listen_health`）在 app 层的映射见 `spec/ipc/09-quick-ops-core.md`：无帧 → `idle`（等待对方说话）；全零帧 ≥60s → `silent_frames`；`PermissionLost` → `perm_lost`；`Snapshot` → `capture_failed`（语义为“暂时失败、正在自动重试”，不是终态），收到 `Recovered` 后清除并恢复 `ok`。

### 1b. 休眠唤醒

- **睡眠**：停止采集、关闭输出闸门、暂停朗读；记录中睡眠按 GE-2 停记录并给一次回执。
- **唤醒**：重新读取并校验全部设备与权限（麦克风、系统输出、同传箱麦克风、系统声音、权限四项）；设备仍在且权限仍允许 → 恢复采集与输出；任一不在 → 进入对应受限态，不自动改道、不重复朗读、不补发睡眠期间的音频。唤醒后网络失败宽免 30s（见 `spec/platform-abstraction/04-addenda-b.md`）。
- **15 分钟无识别自动停记录按墙钟计时**：睡眠期间照常累计；醒来若已超阈值，立即停记录并给回执。

### 1c. 采集恒零

- **麦克风被其他进程独占 / 设备在、权限已授但采集持续为 0**：判定为「没有声音进来」，**不得显示在听/正在收音**，不得伪造波形。按住说话失败文案用「没有声音进来」；有电平但识别为空用「没听清」。不新增状态位。
- 系统声音持续全零按 §1a 的 `PermissionLost` / `Silence` 处理，不当作「在听」。

### 1d. 听源（同室收音）

- **三态**（`link.listen.source`，默认 `system`）：`system` = 现有 Core Audio tap（§1 不变）；`room` = `link.listen.room_mic` 指定的输入设备；`both` = 系统声音 + 房间麦两路。
- **设备引用**：房间麦是**输入设备 UID**（唯一引用，不做名称回落，**不复用**发言侧 `devices.mic_uid`）。未选 / UID 失效 / 设备拔出 / 无权限：如实报错，**不回落系统默认输入**。
- **格式与下游不变**：麦克风侧按 `MicCapture` 契约给 16 kHz 单声道 f32（平台内降混/重采样），与系统声音同一条 30s 环、同一 VAD / 识别 / 翻译；不因听源改识别档位或草稿策略。
- **`both` 合流**：系统声音为主腿、房间麦为影子腿。两路各自采集（独立采集时钟与重采样），按**同一份** `listen.vad.*` 与同一套句尾 / 短段合并规则断句（两条时间轴不同步，样本不交叉喂给同一个 `Segmenter`）；识别只走一条 `AsrScheduler` 队列，翻译、字幕、落库、朗读、串音比对只有一条链。房间腿不产生草稿行。
- **去重（仅 `both`；Cicada `EchoMatch.swift:1-25` 跨语言重实现，只取做法与常量）**：房间腿定稿识别完成、进翻译前，与**最近 30s**（`KEEP_MS`）内的系统腿定稿比较：
  1. **时间窗**：系统句与房间句的起止任一方向相距 ≤3.0s（`WINDOW_MS`）才参与比较；窗外不比较。
  2. **文本相似度**：切分为「单元」——中日韩每字一个单元，其它语言按字母/数字连续串成词，标点 / 空白不计；房间句 ≤2 个单元时只有与某系统句**完全一致**才算重复（保护 “OK / 对” 类短应答）；否则取房间句的相邻词对，被附近系统句词对覆盖的比例 ≥0.6（`CONTAINED`）即重复。
  3. **质量判据**：重复时**保留系统声音腿**（数字 tap 无房间声学与回声，质量更好）。房间句先到、系统句尚未返回时先**保持** 2.5s（`HOLD`，Cicada `EchoMatch.hold`）等系统句；期满仍判不准则作为独立句放行——去重判不准时宁可保留系统一路，**不重复优先**。**晚到的系统句**：房间句已放行后，同一句的系统句若在放行之后才完成识别，按先行房间句是否已上屏二选一——尚未上屏（译文未到、房间句仍在途）→ 抑制房间句，系统句成为唯一一行；已上屏 → 抑制晚到的系统句（**不撤回已显示字幕**、不产生第二行），该句文本仍记入判重供给后续句。
  4. **抑制语义**：被判重复的房间句发内部事件 `AsrSuppressed`（`crates/core` 只摘在途句）：**不翻译、不产生可见定稿 / 字幕行、不落库**；用户无感，无横幅、无重试入口。系统腿句子不受影响——唯一例外是上一条的「晚到的系统句」：先行房间句已上屏时，同一 `AsrSuppressed` 语义摘除该在途系统句，不出第二行。`system` / `room` 单腿不做跨句去重，`room` 独有句照常放行。
  5. **播放回声**：按**实际启用**的 AEC 分流（开关 `link.listen.aec=true` **且**实际输出不是耳机类才算启用，见下面「AEC 启用条件」）。未启用（开关关，或开关开着但输出是耳机类）时，朗读播放期间房间腿沿用第二个 `CaptureEchoGuard`（`effective_exclude_self=false`）暂停整帧；系统腿按自己的采集结论不受影响。启用时房间腿**不再暂停整帧**（`room_echo.accepts_frames()` 恒为真），改由平台层回声明除：播放端抽头（虚拟麦写入含直通、自听、试听、提示音）把 24kHz 单声道参考交给 `MicCapture::push_reference`，VoiceProcessingIO 以 24k 单声道 f32 输入/输出做 AEC，输出再经平台共用 `PcmResampler` 降到 16k 交给同一条 `MicCapture::frames`。系统腿不变。
- **自适应噪声门（仅房间腿；Cicada `RoomMic.swift` 的 `VoiceGate` 跨语言重实现）**：门限 = 最近 30 秒「每秒最静 RMS」的第 1/5 分位 ×2，夹在 0.0015–0.01；不足 3 秒用热身门限 0.004。低于门限的帧**就地置零**（时间轴保持连续）再进同一个 VAD；不叠加第二套振幅滞回（Cicada `VoiceActivity.swift:82` 对自适应门取 `hold=1`），开关抖动由 VAD 既有概率滞回（threshold 0.5 / hysteresis 0.15）承担。噪声门不改变音频时长、不落盘、不产生识别请求。
- **热切换**：听源 / 房间麦改动在下一个句边界生效，在途句按原源完成；room/both 期间发言采集一律不开始（state-machine「听源与同室收音」）。实现：旁听 actor 只在 `Segmenter` 已收句且 `in_speech()==false` 时停旧采集、按新配置重建（`CaptureStopped` 触发），`Starting`/`Warming` 期间不打断。
- **AEC 启用条件（AC-02）**：`link.listen.aec=true` **且**实际输出不是耳机类才启用。实际输出按 `devices.tts_out_uid → devices.tts_out → 系统默认输出` 解析（`PreferredOutput::find`），再用 `ptt_platform::device_events::is_headphone` 分类；耳机类 = 不启用（`MicOpts.aec=false`），无法确认（设备清单读不到）按「没有耳机」启用。VPIO 起不来时返回 `PlatformError::AecUnavailable`：本次房间麦启动失败并只发一次 `perf_warning{kind:"aec_degraded"}`，**没有运行期自动回退**（无 CER 基线）；由用户关开关或下次启动恢复。**自动化阈值与真机记录都未实现（待真机）**：`tests/e2e/thresholds.toml` 不登记 `[aec.*]`（不留无人消费的数字），`tests/e2e/l3` 没有 AEC 用例；判据与钩子见 `spec/ipc/18-e2e-hooks.md` H8。
- **落地**：`room` 与 `both` 的旁听采集都重建为房间麦一路（`PlatformServices.room_mic`，独立的 `MicCapture` 实例；只以 `MicOpts{device:Some(uid), aec}` 启动，**绝不传 `None`**）。**`both`**： 同时起系统声音主腿与房间麦影子腿；未选房间麦时系统腿继续并报一次 `E_LISTEN_ROOM_UNSET`，不再等同 `room`。
- **健康与错误**：房间腿的无帧 / 恒零按 §1a / §1c 的麦克风语义处理（录音期间 5s 无数据 = 故障，退避重建；恒零 = 「没有声音进来」，不伪造波形）。`both` 下房间腿停而系统腿在：系统腿继续，不把整条链路标成失败，错误只报一次；用内部 `Event::ListenRoomLegFailed` 只弹一次横幅、**不** `StopCapture`。「只听电脑声音」的听源状态展示由界面读取。错误码见 `spec/errors.md`。
- **云端方案互斥（M6）**：云端接管（`connecting`/`live`/`reconnecting`）或挂起（`suspended`，含 `fallback_local=false` 降级或首次告知未确认）期间，`both` 房间影子腿不得启动或继续送帧，也不上报 `E_LISTEN_ROOM_UNSET`；已有房间腿的 `Segmenter` 冻结，待去重保持中的影子句予以抑制，禁止在云端接管或挂起期间产出本地 `SubtitleFinal` 或落库。回本地时再恢复起腿并按需 flush。
- **云端旁听与本地模型就绪门禁（M7）**：云端旁听方向启动采音时不要求本地 ASR/VAD 模型就绪，跳过本地引擎预加载；仅当实际以本地方案启动或由云端回落本地时才按需加载并校验，缺失时按 `ErrorCode::ModelMissing`（`E_MODEL_MISSING`）报错并停采集。`run.enabled=false` 总闸优先，两端均不启动。

### 1e. 按应用采集系统音频

- **键与语义**：`link.listen.apps`（bundle id 数组，默认 `[]`）。空 = 全部应用（本应用自身始终排除，§5.1 不变）；非空 = **只采集所选应用**的系统声音。只影响系统声音腿：`link.listen.source=system` 与 `both` 的系统腿生效，`room` 与 `both` 的房间腿不受影响。不做按窗口选择、不做逐应用音量，也不新增第二条采集链路。
- **tap 形态**：空列表沿用全局 tap（`initStereoGlobalTapButExcludeProcesses([本进程])`）；非空改用 mixdown tap（`initStereoMixdownOfProcesses(进程对象列表)`）。**mixdown 的空进程列表绝不回退成全局 tap**（那会静默变成“采集所有应用”）：解析不到任何进程对象时仍建 mixdown tap，它不出帧 → 按 §1a 报 `Idle`，不是故障。
- **进程对象解析**：bundle id 命中「完全相等」或「形如 `{id}.` 前缀」的 CoreAudio 进程对象（helper / 子进程随宿主应用一起采集）；本进程对象永远不在包含列表里。包含对象是**当前已向 CoreAudio 注册的进程**：所选应用尚未出声时没有对象，等它开始出声、对象出现后由采集 worker 低频（约 1 秒）重新解析并**静默重建 tap**；应用退出（对象消失）同样静默重建，已出声的句子照常走完。重建不打断 VAD 语义，只造成极短帧空档。
- **列表（只读事实）**：`system_audio_apps` 列出**此刻正在出声**的应用（名称 + bundle id，helper 归并到宿主应用，排除本应用）；`readable=false` = 系统级读不到，不是「没有应用」。设置页把已保存但当前不在列表里的选择标成「现在没在出声」并允许手动删除，**不自动清理**。
- **运行中修改**：与听源切换同口径——下一个句边界生效（`Segmenter` 已收句且不在语音中），在途句按原范围完成；`Starting`/`Warming` 期间不打断。
- **失败**：打开过滤 tap 时读不到进程对象列表 → 与普通 tap 打开失败同路径（退避、`Snapshot` 慢轮询），不静默退回全局采集；列表命令读不到只降级设置页的列表，不影响采集与已保存的选择。


### 1f. tap 输出的麦克风声道裁剪（AC-01）

- **前提是探测，不是猜测**：部分设备会把本机麦克风混进系统输出；tap 自报的声道数 C 与默认输出设备输入域的声道数 N 在启动与默认输出设备变化时各读一次，探测结果有**三态**：`Unprobed`（还没探测；冷启动，或设备变更后旧结论作废）、`ProbeFailed`（探测过但读不到 C 或 N）、`Probed { tap_channels, mic_channels }`（两项都读到）。经 `get_tap_caps` 与 `tap_caps` 事件对外（每次打开 tap 后公布一次，成功与失败都发；设置页以事件为重建后的最终结果）。设置页打开时调用 `probe_tap_caps` 触发一次**轻量探测**（建临时 tap 读 C、读默认输出设备输入域 N 后立即销毁，不启动采集、不建聚合设备）；`Unprobed` 显示「正在检测…」，`ProbeFailed` 隐藏开关并写「当前设备不支持检测」，只有 `Probed` 显示开关。
- **判据**：纯函数 `select_output_channels(C, N)`：`C > N` 时 `N..C`（丢掉前 N 个麦克风声道），否则整段保留。信号是否非零不参与判定（只作诊断）。开关 `link.listen.trim_output_mic_channels` 默认 `false`；关闭时输出与基线逐字节一致。
- **裁剪点**：20ms 切帧器按保留区间重排交错样本；只有开关打开、探测状态为 `Probed` 且 `C > N` 时输出声道数 = `C − N`，其余情况整段保留、输出 `C`。回调块不保证按源帧对齐：不足一个源帧的尾样本留到下次 `push` 拼接，只输出整块，不丢样本、不重复。不新增第二条采集链路、不改 `CaptureCaps`（不是能力位）。
- **真机证据（AC1-b，不进 CI）**：扬声器 / 有线耳机 / 外置 USB / 蓝牙四类设备的 C/N 与裁剪前后能量记入设备矩阵；未执行前不得写成已验收。
