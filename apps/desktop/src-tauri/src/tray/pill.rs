//! 菜单头用的状态胶囊判定（V2-7；07 §A0 12 行表的 Rust 镜像）。
//!
//! 与前端 `lib/pill/pill.ts::derivePill` 是同一张表的两份实现，**同一组输入向量**（共享夹具
//! `tests/fixtures/pill/cases.json`）钉死一致：行号、`k/sub`、色调、虚线、动作、文案键都对得上。
//! 文案一律取 05 文案表的 `status.*` 键，不自写第二套；只陈述“同传箱自己送出了什么”，不断言外部收听情况（D56）。
//! 红行 1 秒去抖、waking 10 秒窗口属于前端 store，不在这里（菜单每次打开取最新快照，无需去抖）。

use super::text;
use crate::quick::{
    PillDriver, PillInputsDto, PillLlm, PillPassthrough, PillPerm, PillPhase, PillSpeakMode,
};

/// 命中行（同 `PillK`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillK {
    Stopped,
    MuteUser,
    NoInput,
    CannotSend,
    LangPending,
    AwaitSend,
    Tr,
    Translating,
    Wait,
    Standby,
    Orig,
}

impl PillK {
    pub fn id(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::MuteUser => "mute_user",
            Self::NoInput => "no_input",
            Self::CannotSend => "cannot_send",
            Self::LangPending => "lang_pending",
            Self::AwaitSend => "await_send",
            Self::Tr => "tr",
            Self::Translating => "translating",
            Self::Wait => "wait",
            Self::Standby => "standby",
            Self::Orig => "orig",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillSub {
    NoDriver,
    TranslateDown,
    Booting,
    Wake,
}

impl PillSub {
    pub fn id(self) -> &'static str {
        match self {
            Self::NoDriver => "no_driver",
            Self::TranslateDown => "translate_down",
            Self::Booting => "booting",
            Self::Wake => "wake",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillTone {
    Ok,
    Tr,
    Mute,
    Bad,
    Warn,
}

impl PillTone {
    pub fn id(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Tr => "tr",
            Self::Mute => "mute",
            Self::Bad => "bad",
            Self::Warn => "warn",
        }
    }

    /// 菜单头的彩色圆点字符（颜色只做辅助：文案才是含义本身，D5/D18）。
    pub fn dot(self) -> &'static str {
        match self {
            Self::Ok => "🟢",
            Self::Tr => "🟣",
            Self::Mute => "⚪",
            Self::Bad => "🔴",
            Self::Warn => "🟠",
        }
    }
}

/// 修复动作（菜单问题行用；`PillActionId`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillAction {
    Resume,
    Unmute,
    PickMic,
    OpenMicPerm,
    InstallDriver,
    OpenTranslate,
}

impl PillAction {
    pub fn id(self) -> &'static str {
        match self {
            Self::Resume => "resume",
            Self::Unmute => "unmute",
            Self::PickMic => "pick_mic",
            Self::OpenMicPerm => "open_mic_perm",
            Self::InstallDriver => "install_driver",
            Self::OpenTranslate => "open_translate",
        }
    }

    pub fn label(self) -> String {
        text(&format!("status.action.{}", self.id()))
    }

    /// 点击后交给 `quick_run` 的 id（均已在 `QUICK_IDS`）。
    pub fn quick_id(self) -> &'static str {
        match self {
            Self::Resume => "cmd.stop.resume",
            Self::Unmute => "cmd.speak.mute_toggle",
            Self::OpenMicPerm => "cmd.window.permissions",
            Self::InstallDriver => "cmd.window.vmic",
            Self::PickMic | Self::OpenTranslate => "cmd.window.settings",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pill {
    pub k: PillK,
    pub sub: Option<PillSub>,
    /// 完整胶囊文案（不含「· 翻译开」）。
    pub text: String,
    pub short: String,
    pub why: Option<String>,
    pub tone: PillTone,
    pub dashed: bool,
    pub spinner: bool,
    pub show_translate_on: bool,
    pub action: Option<PillAction>,
}

impl Pill {
    /// 菜单头一行：`● 文案（· 翻译开）`。
    pub fn head_line(&self) -> String {
        let mut s = format!("{} {}", self.tone.dot(), self.text);
        if self.show_translate_on {
            s.push(' ');
            s.push_str(&text("status.pill.tr_on_suffix"));
        }
        s
    }

    /// 红行（无法送出/没收到声音）：图标角标用“三角”。
    pub fn is_red(&self) -> bool {
        self.tone == PillTone::Bad
    }
}

struct Row {
    k: PillK,
    sub: Option<PillSub>,
    tone: PillTone,
    why: Option<&'static str>,
    action: Option<PillAction>,
}

fn row(
    k: PillK,
    sub: Option<PillSub>,
    tone: PillTone,
    why: Option<&'static str>,
    action: Option<PillAction>,
) -> Row {
    Row {
        k,
        sub,
        tone,
        why,
        action,
    }
}

/// 12 行判定，自上而下命中即止（逐行对应 `pickRow`）。
fn pick_row(i: &PillInputsDto) -> Row {
    use PillK as K;
    if i.stopped {
        return row(
            K::Stopped,
            None,
            PillTone::Mute,
            Some("status.why.stopped"),
            Some(PillAction::Resume),
        );
    }
    if i.muted {
        return row(
            K::MuteUser,
            None,
            PillTone::Mute,
            Some("status.why.muted"),
            Some(PillAction::Unmute),
        );
    }
    if !i.mic_ready || i.mic_perm == PillPerm::Denied {
        let denied = i.mic_perm == PillPerm::Denied;
        return row(
            K::NoInput,
            None,
            PillTone::Bad,
            Some(if denied {
                "passthrough.reason.no_mic"
            } else {
                "status.why.no_input"
            }),
            Some(if denied {
                PillAction::OpenMicPerm
            } else {
                PillAction::PickMic
            }),
        );
    }
    if i.driver == PillDriver::Missing {
        return row(
            K::CannotSend,
            Some(PillSub::NoDriver),
            PillTone::Bad,
            Some("status.why.no_driver"),
            Some(PillAction::InstallDriver),
        );
    }
    if i.llm == PillLlm::Down && i.speak_mode != PillSpeakMode::Off {
        return row(
            K::CannotSend,
            Some(PillSub::TranslateDown),
            PillTone::Bad,
            Some("status.why.tr_down"),
            Some(PillAction::OpenTranslate),
        );
    }
    if i.lang_pending {
        return row(
            K::LangPending,
            None,
            PillTone::Warn,
            Some("status.why.await_lang"),
            None,
        );
    }
    if i.confirm_pending
        || i.undo_open
        || matches!(i.phase, PillPhase::AwaitConfirm | PillPhase::Holding)
    {
        return row(
            K::AwaitSend,
            None,
            PillTone::Mute,
            Some("status.why.await_send"),
            None,
        );
    }
    if i.phase == PillPhase::Outputting {
        return row(
            K::Tr,
            None,
            PillTone::Tr,
            Some("status.why.sending_tr"),
            None,
        );
    }
    if matches!(
        i.phase,
        PillPhase::Recognizing | PillPhase::Translating | PillPhase::Synthesizing
    ) {
        return row(
            K::Translating,
            None,
            PillTone::Mute,
            Some("status.why.translating"),
            None,
        );
    }
    if i.preparing.is_some() {
        return row(K::Wait, Some(PillSub::Booting), PillTone::Mute, None, None);
    }
    if i.waking {
        return row(
            K::Wait,
            Some(PillSub::Wake),
            PillTone::Mute,
            Some("status.why.resuming"),
            None,
        );
    }
    if i.voiced_recent && i.passthrough == PillPassthrough::On {
        return row(
            K::Orig,
            None,
            PillTone::Ok,
            Some(if i.speak_mode == PillSpeakMode::Off {
                "status.why.sending_orig"
            } else {
                "status.why.sending_orig_tr_on"
            }),
            None,
        );
    }
    // 其余（无声音/无电平数据/总闸关/未知）→ 待命，绝不落 orig。
    row(
        K::Standby,
        None,
        PillTone::Mute,
        Some(
            if i.voiced_recent && i.passthrough == PillPassthrough::Off {
                "status.why.passthrough_off"
            } else {
                "status.why.standby"
            },
        ),
        None,
    )
}

/// 文案键（前端 `TEXT` 表）。
pub fn text_key(k: PillK, sub: Option<PillSub>) -> &'static str {
    match (k, sub) {
        (PillK::Stopped, _) => "status.pill.not_sending.stopped",
        (PillK::MuteUser, _) => "status.pill.not_sending.muted",
        (PillK::NoInput, _) => "status.pill.not_sending.no_input",
        (PillK::CannotSend, Some(PillSub::TranslateDown)) => "status.pill.not_sending.tr_down",
        (PillK::CannotSend, _) => "status.pill.not_sending.no_driver",
        (PillK::LangPending, _) => "status.pill.not_sending.await_lang",
        (PillK::AwaitSend, _) => "status.pill.not_sending.await_send",
        (PillK::Tr, _) => "status.pill.sending_tr",
        (PillK::Translating, _) => "status.pill.not_sending.translating",
        (PillK::Wait, Some(PillSub::Wake)) => "status.pill.resuming",
        (PillK::Wait, _) => "status.pill.preparing",
        (PillK::Standby, _) => "status.pill.standby",
        (PillK::Orig, _) => "status.pill.sending_orig",
    }
}

pub fn short_key(k: PillK) -> String {
    format!("status.pill.short.{}", k.id())
}

/// 纯函数：输入 → 命中行与文案。
pub fn derive(i: &PillInputsDto) -> Pill {
    let r = pick_row(i);
    let prep = (r.k == PillK::Wait && r.sub == Some(PillSub::Booting))
        .then_some(i.preparing)
        .flatten();
    let key = text_key(r.k, r.sub);
    let body = match prep {
        Some(p) => text(key)
            .replace("{n}", &p.done.to_string())
            .replace("{total}", &p.total.to_string()),
        None => text(key),
    };
    Pill {
        k: r.k,
        sub: r.sub,
        text: body,
        short: text(&short_key(r.k)),
        why: r.why.map(text),
        tone: r.tone,
        dashed: r.k == PillK::Standby,
        spinner: r.k == PillK::Wait,
        show_translate_on: i.speak_mode != PillSpeakMode::Off && r.k != PillK::Stopped,
        action: r.action,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn cases() -> Vec<Value> {
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/pill/cases.json");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(p).expect("读夹具"))
            .expect("夹具是合法 JSON");
        v["cases"].as_array().cloned().expect("cases 数组")
    }

    fn inputs_of(v: &Value) -> PillInputsDto {
        // 夹具 inputs 是 PillInputs 的子集（camelCase，缺项取保守默认）；`PillInputsDto` 同名同格式。
        serde_json::from_value(v.clone()).expect("inputs 可解析为 PillInputsDto")
    }

    /// 与前端 `pill.test.ts` 同一组断言：k/sub/tone/dashed/action/文案键。
    #[test]
    fn pill_rust_mirror_matches_shared_fixture_with_frontend() {
        let cs = cases();
        assert!(cs.len() >= 20, "夹具不能被悄悄清空");
        for c in cs {
            let name = c["name"].as_str().unwrap_or("?");
            let inputs = inputs_of(&c["inputs"]);
            let p = derive(&inputs);
            let e = &c["expect"];
            assert_eq!(p.k.id(), e["k"].as_str().unwrap_or(""), "{name}: k");
            assert_eq!(p.sub.map(PillSub::id), e["sub"].as_str(), "{name}: sub");
            assert_eq!(
                p.tone.id(),
                e["tone"].as_str().unwrap_or(""),
                "{name}: tone"
            );
            assert_eq!(
                p.dashed,
                e["dashed"].as_bool().unwrap_or(false),
                "{name}: dashed"
            );
            assert_eq!(
                p.action.map(PillAction::id),
                e["action"].as_str(),
                "{name}: action"
            );
            let want = text(e["text_key"].as_str().unwrap_or(""))
                .replace(
                    "{n}",
                    &inputs
                        .preparing
                        .map(|p| p.done.to_string())
                        .unwrap_or_default(),
                )
                .replace(
                    "{total}",
                    &inputs
                        .preparing
                        .map(|p| p.total.to_string())
                        .unwrap_or_default(),
                );
            assert_eq!(p.text, want, "{name}: text");
            assert_eq!(
                p.short,
                text(e["short_key"].as_str().unwrap_or("")),
                "{name}: short"
            );
            assert_eq!(p.spinner, e["k"] == "wait", "{name}: spinner");
        }
    }

    #[test]
    fn default_inputs_are_conservative_no_input_and_standby_never_guesses_orig() {
        assert_eq!(derive(&PillInputsDto::default()).k, PillK::NoInput);
        let only_mic = PillInputsDto {
            mic_ready: true,
            ..Default::default()
        };
        let p = derive(&only_mic);
        assert_eq!(p.k, PillK::Standby);
        assert!(p.dashed);
    }

    #[test]
    fn translate_on_suffix_follows_speak_mode_but_not_stopped() {
        let base = PillInputsDto {
            mic_ready: true,
            mic_perm: PillPerm::Granted,
            driver: PillDriver::Ok,
            llm: PillLlm::Ok,
            speak_mode: PillSpeakMode::Hold,
            ..Default::default()
        };
        assert!(derive(&base).head_line().ends_with("· 翻译开"));
        let off = PillInputsDto {
            speak_mode: PillSpeakMode::Off,
            ..base.clone()
        };
        assert!(!derive(&off).head_line().contains("翻译开"));
        let stopped = PillInputsDto {
            stopped: true,
            ..base
        };
        assert!(!derive(&stopped).head_line().contains("翻译开"));
    }
}
