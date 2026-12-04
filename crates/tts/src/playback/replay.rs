//! 重播缓存（audio-pipeline「重播缓存」`audio.replay_cache_n`、ipc `tts_replay{utt_id}`）。
//!
//! 两类条目：已读完的整句 PCM（最近 N 句，供 `replay_last`/点 ▶）与“被略过/合成失败的句子文本”
//! （供“未朗读 ▶”补读时重新合成）。**只在内存、会话结束清除**（`clear`）。文本仅存内存，不进日志。

use std::collections::VecDeque;

use crate::engine::SynthAudio;

/// 被略过句子的重合成所需信息。
#[derive(Clone, PartialEq)]
pub struct SkippedText {
    pub utt_id: u64,
    pub text: String,
    pub lang: String,
    pub voice: Option<String>,
}

impl std::fmt::Debug for SkippedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkippedText")
            .field("utt_id", &self.utt_id)
            .field("text_chars", &self.text.chars().count())
            .finish()
    }
}

/// 缓存里取出的东西。
#[derive(Debug, Clone, PartialEq)]
pub enum ReplayItem {
    /// 直接重放已有 PCM（不再合成）。
    Audio {
        utt_id: u64,
        chunks: Vec<SynthAudio>,
    },
    /// 需要重新合成。
    Resynth(SkippedText),
}

#[derive(Debug, Default)]
pub struct ReplayCache {
    audio_n: usize,
    skipped_n: usize,
    audio: VecDeque<(u64, Vec<SynthAudio>)>,
    skipped: VecDeque<SkippedText>,
}

impl ReplayCache {
    pub fn new(audio_n: usize, skipped_n: usize) -> Self {
        Self {
            audio_n: audio_n.max(1),
            skipped_n: skipped_n.max(1),
            audio: VecDeque::new(),
            skipped: VecDeque::new(),
        }
    }

    /// 记一句读完的译音。同 id 覆盖；超出容量淘汰最旧。
    pub fn record_audio(&mut self, utt_id: u64, chunks: Vec<SynthAudio>) {
        self.audio.retain(|(id, _)| *id != utt_id);
        self.skipped.retain(|s| s.utt_id != utt_id);
        self.audio.push_back((utt_id, chunks));
        while self.audio.len() > self.audio_n {
            self.audio.pop_front();
        }
    }

    /// 记一句被略过/失败的句子（保留文本供补读）。
    pub fn record_skipped(&mut self, s: SkippedText) {
        self.skipped.retain(|x| x.utt_id != s.utt_id);
        self.skipped.push_back(s);
        while self.skipped.len() > self.skipped_n {
            self.skipped.pop_front();
        }
    }

    pub fn get(&self, utt_id: u64) -> Option<ReplayItem> {
        if let Some((id, c)) = self.audio.iter().find(|(id, _)| *id == utt_id) {
            return Some(ReplayItem::Audio {
                utt_id: *id,
                chunks: c.clone(),
            });
        }
        self.skipped
            .iter()
            .find(|s| s.utt_id == utt_id)
            .cloned()
            .map(ReplayItem::Resynth)
    }

    /// 最近一句已读完的译音。
    pub fn last_audio(&self) -> Option<ReplayItem> {
        self.audio.back().map(|(id, c)| ReplayItem::Audio {
            utt_id: *id,
            chunks: c.clone(),
        })
    }

    /// 补读后从“略过”表移除（避免重复补读同一条）。
    pub fn take_skipped(&mut self, utt_id: u64) -> Option<SkippedText> {
        let pos = self.skipped.iter().position(|s| s.utt_id == utt_id)?;
        self.skipped.remove(pos)
    }

    pub fn audio_len(&self) -> usize {
        self.audio.len()
    }

    pub fn skipped_len(&self) -> usize {
        self.skipped.len()
    }

    /// 会话结束清除。
    pub fn clear(&mut self) {
        self.audio.clear();
        self.skipped.clear();
    }
}
