//! 公共类型（core-api.md §1 中与状态机相关的子集）。

use std::sync::Arc;

/// 会话内单调递增的句 ID。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UtteranceId(pub u64);

/// 链路：发言 / 旁听。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Chain {
    Speak,
    Listen,
}

/// 语言代码（取值由 spec/languages.json 注册表决定；业务代码不得穷举）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Lang(pub Arc<str>);

impl Lang {
    pub fn new(code: &str) -> Self {
        Lang(Arc::from(code))
    }
}

/// 音频缓冲的不透明引用（实际 PCM 由 audio 层持有，状态机不碰数据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmRef(pub u64);

/// 权限种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermKind {
    Mic,
    SysAudio,
}

/// 音色选择意图（固定音色或系统朗读）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceKind {
    Cloned,
    Fixed,
    System,
}
