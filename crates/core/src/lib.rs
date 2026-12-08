//! 业务内核：状态机、配置、错误类型（会话编排/上下文/热词等后续卡补充）。
//! 只依赖 trait，不依赖具体平台与模型实现；无 IO，无平台 API；日志不含识别/翻译文本。
//!
//! 契约：spec/state-machine.md、spec/config.schema.json、spec/migrations.md、spec/errors.md。

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod backlog;
pub mod catchup;
pub mod config;
pub mod config_io;
pub mod diagnostics;
pub mod echo_guard;
pub mod error;
pub mod flags;
pub mod interpreter;
pub mod langs;
pub mod listen_unread;
pub mod llm_compare;
pub mod migrate;
pub mod preset;
pub mod privacy;
pub mod ptt_ux;
pub mod quick_phrase;
pub mod run;
pub mod scene;
pub mod send_gate;
pub mod session;
pub mod speak_est;
pub mod speak_mode;
pub mod state;
pub mod types;
pub mod ui_state;
pub mod version;

pub use flags::{Diarization, Disclosure, FeatureFlags, TaskMode};
pub use interpreter::{Direction, Interpreter, LinkPhase, LinkState, Scheme};
pub use langs::{LangEntry, LangError, LangRegistry};
pub use version::{check_api_version, ApiVersionMismatch, API_VERSION};

pub use config::{Config, ConfigIssue, LoadOutcome};
pub use error::{AppError, ErrorCode, Retry};
pub use speak_mode::{classify_sentence, SentenceLang, SpeakMode};
pub use state::{step, Action, ChainState, Event, Phase, StepCfg, Transition, UiEvent};
pub use types::{Chain, Lang, PcmRef, PermKind, UtteranceId, VoiceKind};

// GATE-PROOF: comment-only touch so the changed-paths selector runs the macOS job (throwaway PR).
