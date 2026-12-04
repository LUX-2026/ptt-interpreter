//! 同室双路去重（票 A3）：`both` 下同句话从系统声音与房间麦各来一次，按「时间窗 + 文本相似度」判回声。
//!
//! 跨语言重实现 Cicada `Sources/Cicada/EchoMatch.swift:1-25`（只取做法与常量，不抄代码）：
//! - 房间腿的句子只与**它附近**（±[`WINDOW_MS`]）的系统腿句子比较；
//! - 按词对包含率判断：房间句的词对有多少出现在附近的系统句里，≥ [`CONTAINED`] 即回声；
//! - ≤2 个单元（“OK”“对”）只有完全一致才算回声，避免把短应答误吞；
//! - 判不准时保留系统声音一路（spec/audio-pipeline §1d：不产生重复句优先）。
//!
//! 中文/日文/韩文每个字算一个单元，其它语言按字母/数字连续串成词；标点与空白不计。
//! 时间用毫秒墙钟（actor 的 `Clock`），窗口/保留期与实现无关、可注入时钟测试。

use std::time::Duration;

/// 房间句前后多久内的系统句参与比较（Cicada `EchoMatch.window = 3.0`）。
pub(super) const WINDOW_MS: u64 = 3_000;
/// 房间句等系统句返回的最长时间（Cicada `EchoMatch.hold = 2.5`）。
/// 单测里缩短等待，语义不变（生产固定 2.5s）。
#[cfg(not(test))]
pub(super) const HOLD: Duration = Duration::from_millis(2_500);
#[cfg(test)]
pub(super) const HOLD: Duration = Duration::from_millis(50);
/// 房间句词对被附近系统句覆盖的比例达到该值即判回声（Cicada `EchoMatch.contained = 0.6`）。
pub(super) const CONTAINED: f64 = 0.6;
/// 附近系统句的保留时长（Cicada `recentMeeting` 保留 30s）。
pub(super) const KEEP_MS: u64 = 30_000;

/// 一句已识别文本及其起止（毫秒墙钟；由片段时长倒推起点）。
#[derive(Debug, Clone)]
pub(super) struct Heard {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl Heard {
    pub(super) fn new(text: impl Into<String>, start_ms: u64, end_ms: u64) -> Self {
        Self {
            text: text.into(),
            start_ms,
            end_ms,
        }
    }
}

/// `room` 是否为附近 `online` 某句的回声（应抑制房间腿）。
pub(super) fn is_echo(room: &Heard, online: &[Heard]) -> bool {
    let from = room.start_ms.saturating_sub(WINDOW_MS);
    let to = room.end_ms.saturating_add(WINDOW_MS);
    let near: Vec<&Heard> = online
        .iter()
        .filter(|h| h.end_ms >= from && h.start_ms <= to)
        .collect();
    if near.is_empty() {
        return false;
    }
    let r = units(&room.text);
    if r.is_empty() {
        return false;
    }
    let o: Vec<Vec<String>> = near.iter().map(|h| units(&h.text)).collect();
    // 一两个词（“OK”“对”）：必须原样一致，避免把短应答当回声吞掉。
    if r.len() <= 2 {
        return o.iter().any(|u| u == &r);
    }
    let mine = pairs(&r);
    let theirs: std::collections::HashSet<String> = o.iter().flat_map(|u| pairs(u)).collect();
    let hit = mine.iter().filter(|p| theirs.contains(*p)).count();
    hit as f64 / mine.len() as f64 >= CONTAINED
}

/// 小写词 + 单个 CJK 字符；标点与空白分隔词。
fn units(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if is_cjk(c) {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            out.push(c.to_string());
        } else if c.is_alphanumeric() {
            word.push(c);
        } else if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn pairs(u: &[String]) -> Vec<String> {
    if u.len() < 2 {
        return u.to_vec();
    }
    u.windows(2).map(|w| format!("{} {}", w[0], w[1])).collect()
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(text: &str, start_ms: u64, end_ms: u64) -> Heard {
        Heard::new(text, start_ms, end_ms)
    }

    #[test]
    fn a_room_copy_of_a_near_system_line_is_an_echo() {
        let room = heard("we should start the meeting now", 10_000, 12_000);
        let online = [heard("okay we should start the meeting now", 9_000, 11_800)];
        assert!(is_echo(&room, &online));
    }

    #[test]
    fn cjk_is_matched_character_by_character() {
        let room = heard("我们今天开始开会", 10_000, 12_000);
        let online = [heard("好，我们今天开始开会吧", 9_500, 11_500)];
        assert!(is_echo(&room, &online));
    }

    #[test]
    fn a_different_line_in_the_window_is_not_an_echo() {
        let room = heard("the budget is ready for review", 10_000, 12_000);
        let online = [heard("please send the report tomorrow", 9_000, 11_800)];
        assert!(!is_echo(&room, &online));
    }

    #[test]
    fn lines_outside_the_window_are_ignored() {
        let room = heard("we should start the meeting now", 20_000, 22_000);
        let online = [heard("we should start the meeting now", 9_000, 11_000)];
        assert!(!is_echo(&room, &online));
    }

    #[test]
    fn short_replies_need_the_very_same_words() {
        let room = heard("OK", 10_000, 10_500);
        assert!(is_echo(&room, &[heard("OK", 9_600, 9_900)]));
        assert!(!is_echo(&room, &[heard("okay", 9_600, 9_900)]));
        // 两个词也一样：原样一致才算。
        let two = heard("thank you", 10_000, 11_000);
        assert!(is_echo(&two, &[heard("thank you", 9_000, 9_800)]));
        assert!(!is_echo(&two, &[heard("thanks a lot", 9_000, 9_800)]));
    }

    #[test]
    fn containment_threshold_is_sixty_percent_of_room_pairs() {
        // 房间 5 个词 → 4 个词对；系统句含其中 2 对 = 50% → 不是回声。
        let room = heard("alpha beta gamma delta epsilon", 10_000, 12_000);
        let half = [heard("alpha beta something else", 9_000, 11_800)];
        assert!(!is_echo(&room, &half));
        // 含其中 3 对 = 75% → 回声。
        let most = [heard("alpha beta gamma delta", 9_000, 11_800)];
        assert!(is_echo(&room, &most));
    }

    #[test]
    fn empty_or_punctuation_only_lines_are_never_echoes() {
        let room = heard("……", 10_000, 12_000);
        assert!(!is_echo(&room, &[heard("anything", 9_000, 11_800)]));
    }

    #[test]
    fn units_split_cjk_and_words_and_drop_punctuation() {
        assert_eq!(units("Hello, 世界！OK"), ["hello", "世", "界", "ok"]);
        assert_eq!(units("  ...  "), Vec::<String>::new());
    }
}
