//! 发言增量识别的账本与合并（spec/audio-pipeline/01 §2f）。
//!
//! 按住期间，切分器（`SentenceCutter::pause_push`）在停顿处切出**首尾相接**的样本区间，actor 把每个区间立刻送去后台识别；
//! 松键后只把“尾段”（最后一个切点之后）送识别，等所有段都回来，按序合并成整句原文，再走和整句识别完全相同的后续流程。
//! 本模块不碰音频、不起任务：只记每段的状态并判定“等 / 可合并 / 必须回退整句识别”。
//!
//! **回退整句识别**（不降低准确率的兜底，原音频始终完整保留在 `last_pcm`）：任一段识别失败；或某段音频明显有声（够长、峰值高）
//! 却识别成空——说明这一段没认出来，宁可整句重识别。

use std::ops::Range;

use ptt_asr::Transcription;

/// 一段的识别状态。
#[derive(Debug, Clone, PartialEq, Eq)]
enum PartState {
    Pending,
    Done(Transcription),
    Failed,
}

#[derive(Debug, Clone)]
struct Part {
    range: Range<usize>,
    state: PartState,
    /// 这一段“明显有声”（够长且峰值高于静音门限）：识别成空就不可信。
    loud: bool,
}

/// `poll` 的结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poll {
    /// 还有段在识别。
    Waiting,
    /// 全部回来了，合并后的整句原文（可能为空 = 整句无话）+ 这一句的引擎语种标签（09c）。
    Ready(Transcription),
    /// 必须回退整句识别（原因只用于日志，不含文本）。
    Fallback(&'static str),
}

/// 增量识别账本（每次录音一份；`reset` 换代）。
#[derive(Debug, Default)]
pub struct Inc {
    epoch: u64,
    parts: Vec<Part>,
    finalizing: bool,
}

impl Inc {
    /// 新一次录音/回退后：清账并换代（在途旧段的结果因代际不符被忽略）。
    pub fn reset(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.parts.clear();
        self.finalizing = false;
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// 已登记的段数。
    pub fn len(&self) -> usize {
        self.parts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn is_finalizing(&self) -> bool {
        self.finalizing
    }

    /// 登记一个送识别的段，返回它的序号。
    pub fn add(&mut self, range: Range<usize>, loud: bool) -> usize {
        self.parts.push(Part {
            range,
            state: PartState::Pending,
            loud,
        });
        self.parts.len() - 1
    }

    /// 记录一段的识别结果。代际不符/序号越界/重复回报 → 忽略并返回 false。
    pub fn set(&mut self, epoch: u64, seq: usize, res: Result<Transcription, ()>) -> bool {
        if epoch != self.epoch {
            return false;
        }
        match self.parts.get_mut(seq) {
            Some(p) if p.state == PartState::Pending => {
                p.state = res.map_or(PartState::Failed, PartState::Done);
                true
            }
            _ => false,
        }
    }

    /// 松键：进入收尾（之后 `poll` 才会给出 Ready/Fallback）。
    pub fn begin_finalize(&mut self) {
        self.finalizing = true;
    }

    /// 评估当前状态。未进入收尾一律 `Waiting`；已有失败的段尽早回退（不等其余段）。
    pub fn poll(&self) -> Poll {
        if !self.finalizing {
            return Poll::Waiting;
        }
        if self.parts.iter().any(|p| p.state == PartState::Failed) {
            return Poll::Fallback("part_failed");
        }
        if self.parts.iter().any(|p| p.state == PartState::Pending) {
            return Poll::Waiting;
        }
        if self
            .parts
            .iter()
            .any(|p| p.loud && matches!(&p.state, PartState::Done(t) if t.text.trim().is_empty()))
        {
            return Poll::Fallback("loud_part_empty");
        }
        let texts: Vec<&str> = self
            .parts
            .iter()
            .filter_map(|p| match &p.state {
                PartState::Done(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect();
        Poll::Ready(Transcription {
            text: merge(&texts),
            lang: self.merged_label(),
        })
    }

    /// 整句的语种标签：取**样本最多、带标签**的那一段（一句里最长的段最能代表这句话的语种）。
    /// 各段标签不一致时不投票、不混判——只把最长段的标签当整句的标签。
    fn merged_label(&self) -> Option<String> {
        self.parts
            .iter()
            .filter_map(|p| match &p.state {
                PartState::Done(t) => t
                    .lang
                    .as_deref()
                    .map(|l| (p.range.end.saturating_sub(p.range.start), l)),
                _ => None,
            })
            .max_by_key(|(len, _)| *len)
            .map(|(_, l)| l.to_string())
    }

    /// 各段样本区间（测试/日志用）。
    pub fn ranges(&self) -> Vec<Range<usize>> {
        self.parts.iter().map(|p| p.range.clone()).collect()
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF
        | 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

/// 按序合并各段原文：去掉空段；相邻两段任一侧在边界处是 CJK 字符/全角标点就直接相接，否则补一个空格（拉丁词之间）。
pub fn merge(parts: &[&str]) -> String {
    let mut out = String::new();
    for t in parts.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        if let (Some(last), Some(first)) = (out.chars().last(), t.chars().next()) {
            if !(is_cjk(last) || is_cjk(first)) {
                out.push(' ');
            }
        }
        out.push_str(t);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_joins_cjk_directly_and_latin_with_a_space() {
        assert_eq!(
            merge(&["我觉得这个方案可以。", "我们下周再讨论。"]),
            "我觉得这个方案可以。我们下周再讨论。"
        );
        assert_eq!(
            merge(&["Let's review the budget.", "Then we ship it."]),
            "Let's review the budget. Then we ship it."
        );
        // 中英交界：不加空格（与整句识别输出里中英相接的写法一致）
        assert_eq!(
            merge(&["我们用", "Kubernetes 部署"]),
            "我们用Kubernetes 部署"
        );
        assert_eq!(merge(&["", "  ", "好的"]), "好的");
        assert_eq!(merge(&[]), "");
    }

    fn t(s: &str) -> Transcription {
        Transcription {
            text: s.to_string(),
            lang: None,
        }
    }

    fn inc_with(texts: &[Result<&str, ()>], loud: &[bool]) -> Inc {
        let mut i = Inc::default();
        for (n, _) in texts.iter().enumerate() {
            i.add(n * 10..n * 10 + 10, loud[n]);
        }
        for (n, r) in texts.iter().enumerate() {
            i.set(i.epoch(), n, r.map(t));
        }
        i
    }

    #[test]
    fn waits_until_finalizing_and_all_parts_are_back() {
        let mut i = Inc::default();
        let e = i.epoch();
        i.add(0..10, true);
        i.add(10..20, true);
        assert_eq!(i.poll(), Poll::Waiting, "未松键不下结论");
        i.begin_finalize();
        assert_eq!(i.poll(), Poll::Waiting);
        assert!(i.set(e, 1, Ok(t("B"))), "后一段先回来也行");
        assert_eq!(i.poll(), Poll::Waiting);
        assert!(i.set(e, 0, Ok(t("A"))));
        assert_eq!(
            i.poll(),
            Poll::Ready(t("A B")),
            "按序号合并，与到达顺序无关"
        );
        assert!(!i.set(e, 0, Ok(t("again"))), "重复回报忽略");
    }

    #[test]
    fn failed_part_falls_back_immediately() {
        let mut i = Inc::default();
        let e = i.epoch();
        i.add(0..10, true);
        i.add(10..20, true);
        i.begin_finalize();
        i.set(e, 0, Err(()));
        assert_eq!(i.poll(), Poll::Fallback("part_failed"), "不等其余段");
    }

    #[test]
    fn loud_part_recognised_as_empty_falls_back_but_quiet_empty_is_fine() {
        let mut i = inc_with(&[Ok("你好"), Ok("")], &[true, true]);
        i.begin_finalize();
        assert_eq!(i.poll(), Poll::Fallback("loud_part_empty"));
        let mut i = inc_with(&[Ok("你好"), Ok("")], &[true, false]);
        i.begin_finalize();
        assert_eq!(i.poll(), Poll::Ready(t("你好")), "静音尾段识别为空是正常的");
        let mut i = inc_with(&[Ok("")], &[false]);
        i.begin_finalize();
        assert_eq!(i.poll(), Poll::Ready(t("")));
    }

    #[test]
    fn merged_label_comes_from_the_longest_labelled_part() {
        let mut i = Inc::default();
        let e = i.epoch();
        i.add(0..100, true);
        i.add(100..400, true);
        i.begin_finalize();
        i.set(
            e,
            0,
            Ok(Transcription {
                text: "我们".into(),
                lang: Some("<|zh|>".into()),
            }),
        );
        i.set(
            e,
            1,
            Ok(Transcription {
                text: "then ship it".into(),
                lang: Some("<|en|>".into()),
            }),
        );
        match i.poll() {
            Poll::Ready(t) => {
                assert_eq!(t.text, "我们then ship it");
                assert_eq!(t.lang.as_deref(), Some("<|en|>"), "整句取最长段的标签");
            }
            other => panic!("{other:?}"),
        }
        // 没有标签时整句也没有标签（下游回退文本判定）。
        let mut i = inc_with(&[Ok("你好")], &[true]);
        i.begin_finalize();
        assert_eq!(i.poll(), Poll::Ready(t("你好")));
    }

    #[test]
    fn reset_bumps_epoch_and_ignores_stale_results() {
        let mut i = Inc::default();
        let old = i.epoch();
        i.add(0..10, true);
        i.reset();
        assert!(i.is_empty() && !i.is_finalizing());
        i.add(0..10, true);
        assert!(!i.set(old, 0, Ok(t("stale"))), "旧代际的结果不得写进新账本");
        assert!(i.set(i.epoch(), 0, Ok(t("fresh"))));
    }
}
