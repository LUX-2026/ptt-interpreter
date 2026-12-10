# Changelog

All notable changes are listed here, newest first. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/). Release notes on GitHub are built from the section of the tagged version.

## [Unreleased]

### Added

- DMG 内附《首次打开.txt》：首次打开、升级放行与权限授予步骤，与发布页、README、常见问题同一套文字，README 补下载校验命令；模型组合：安装包可带推荐包或最小包，「本机模型」按能力分组显示组合内、在用与已下载状态；关于页与第三方许可清单。
- 虚拟麦克风四态（已可用 / 未安装 / 已安装未加载 / 读取失败）贯穿向导、面板、设置与设备状态，读不到不再当成没装；驱动安装与修复的后端命令已具备「一键」能力：安装按清单官方直链下载并校验 pkg，经系统管理员授权安装，并在同一次授权里重启系统音频服务；驱动在盘但系统未枚举时可重启系统音频服务（声音中断 1-2 秒），取消不改状态、失败可重试。向导里的对应按钮仍打开官方安装页，界面接线在 #175。
- 设置「字幕与识别」新增两个开关：去掉系统声音里的自己的麦克风声道（仅当设备把麦克风混进输出时，按探测结果决定是否可开）；房间麦克风回声消除（外放时用播放端参考信号做 AEC，耳机时不启用；VPIO 起不来只报一次 `aec_degraded`，不静默回退）。

### Changed

- 引导收为四步骨架，完成页按四项地基给结论；`guided` 只在用户选择出口时写入，重启仍回到完成页。
- 推荐包成员就地读取；删除失败回滚组合并把偏好同步到运行期声音；面板确认卡只在真正发言后出现，读取/下载/重启中不再给出错误结论；旁听说话人标注改为异步，定稿不再等标注，标注晚到只补称呼与不确定标记，开启说话人区分时相邻短句不再合并、各自成行。

## [1.0.0] - 2026-12-04

First public release.

### Added

- 旁听：系统声音 → VAD → 本地识别 → 翻译 → 双语字幕，可选朗读。
- 发言：按住说话 / 一直说 / 点击开始结束，本地合成后写入虚拟麦克风；支持确认后发送。
- 说话人区分、内置多音色 TTS、术语表与常用语。
- 历史记录与增量纪要；译文可修正。
- 设备能力报告与一键体检；原声直通。
- 可选：同网络字幕页、云端实时同传。
- 源码公开，PolyForm Noncommercial 1.0.0（仅限非商业使用）；提供构建、测试、契约检查与打包脚本。

## Pre-release history

- 2026-11: listen and speak chains working end to end; local speech models, speaker diarization, TTS and virtual microphone integrated; main window, subtitle overlay, quick panel and onboarding usable; end-to-end tests and packaging in place; built on Rust, Tauri v2 and Svelte 5 with a local-first privacy boundary, platform abstraction, contract-first specs and automated checks.
