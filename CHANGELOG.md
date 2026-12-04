# Changelog

All notable changes are listed here, newest first. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/). Release notes on GitHub are built from the section of the tagged version.

## [Unreleased]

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

- 2026-11: listen and speak chains working end to end; local speech models, speaker diarization, TTS and virtual microphone integrated; main window, subtitle overlay, quick panel and onboarding usable; end-to-end tests and packaging in place.
- 2026-10: project started on Rust, Tauri v2 and Svelte 5 with a local-first privacy boundary; platform abstraction, contract-first specs and automated checks established.
