//! 发言增量识别（audio-pipeline §2f）：按住期间切段后台识别，松键后只识别尾段并合并；失败/可疑回退整句识别。
//! 走真实 actor 链路；识别引擎按“送来的 PCM 长度”返回文本（并记录每次调用的长度），切句器按脚本在指定样本位置给切点。

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use ptt_asr::{AsrEngine, AsrError};
use ptt_translate::fake::Step;

use super::super::fakes::FakeSynth;
use super::super::live::SentenceCutter;
use super::super::testkit::Harness;
use super::super::{Input, Notice, SpeakCfg};

const RATE: usize = 16_000;

/// 按 PCM 长度返回文本的识别引擎；`Err` 表示该长度的识别失败。
struct LenAsr {
    by_len: HashMap<usize, Result<String, String>>,
    lens: Arc<Mutex<Vec<usize>>>,
}

impl AsrEngine for LenAsr {
    fn transcribe(&mut self, samples: &[f32], _: u32) -> Result<String, AsrError> {
        self.lens.lock().unwrap().push(samples.len());
        match self.by_len.get(&samples.len()) {
            Some(Ok(t)) => Ok(t.clone()),
            Some(Err(e)) => Err(AsrError::Engine(e.clone())),
            None => Ok("unexpected".into()),
        }
    }
}

/// 脚本切点：累计喂入样本数达到 `ends[i]` 时切出 `committed..ends[i]`。
struct PauseScript {
    ends: Vec<usize>,
    fed: usize,
    next: usize,
    committed: usize,
}

impl PauseScript {
    fn new(ends: &[usize]) -> Self {
        Self {
            ends: ends.to_vec(),
            fed: 0,
            next: 0,
            committed: 0,
        }
    }
}

impl SentenceCutter for PauseScript {
    fn push(&mut self, _: &[f32]) -> Vec<Vec<f32>> {
        Vec::new()
    }
    fn flush(&mut self) -> Vec<Vec<f32>> {
        Vec::new()
    }
    fn pause_push(&mut self, samples: &[f32]) -> Vec<Range<usize>> {
        self.fed += samples.len();
        let mut out = Vec::new();
        while self.next < self.ends.len() && self.fed >= self.ends[self.next] {
            out.push(self.committed..self.ends[self.next]);
            self.committed = self.ends[self.next];
            self.next += 1;
        }
        out
    }
    fn pause_committed(&self) -> usize {
        self.committed
    }
    fn pause_reset(&mut self) {
        self.fed = 0;
        self.next = 0;
        self.committed = 0;
    }
}

fn mk(
    incremental: bool,
    ends: &[usize],
    texts: &[(usize, Result<&str, &str>)],
    tr: Vec<Step>,
) -> (Harness, Arc<Mutex<Vec<usize>>>) {
    let lens = Arc::new(Mutex::new(Vec::new()));
    let engine = LenAsr {
        by_len: texts
            .iter()
            .map(|(n, r)| (*n, r.map(str::to_string).map_err(str::to_string)))
            .collect(),
        lens: Arc::clone(&lens),
    };
    let mut c = SpeakCfg::new("zh", "en");
    c.incremental = incremental;
    let h = Harness::with_engine(
        c,
        Arc::new(Mutex::new(engine)),
        tr,
        FakeSynth::new(24_000, 500),
        Box::new(PauseScript::new(ends)),
    );
    (h, lens)
}

fn tone(secs: usize) -> Input {
    Harness::tone_frame(u32::try_from(secs * 1000).unwrap())
}

fn silence(secs: usize) -> Input {
    Input::MicFrame {
        samples: vec![0.0; secs * RATE].into(),
        sample_rate: 16_000,
        channels: 1,
    }
}

fn src_of(n: Notice) -> String {
    match n {
        Notice::ConfirmRequest { src, .. } => src.0,
        other => panic!("not a confirm: {other:?}"),
    }
}

fn is_confirm(n: &Notice) -> bool {
    matches!(n, Notice::ConfirmRequest { .. })
}

/// 核心：按住期间第 2 秒处的切点让前 2 秒在说话时就送去识别；松键后只识别最后 1 秒；合并后的原文进翻译。
#[tokio::test(start_paused = true)]
async fn hold_recognises_finished_part_early_and_release_only_decodes_the_tail() {
    let (mut h, lens) = mk(
        true,
        &[2 * RATE],
        &[
            (2 * RATE, Ok("我觉得这个方案可以。")),
            (RATE, Ok("我们下周再讨论。")),
        ],
        vec![Step::ok("I think the plan works. Let's discuss next week.")],
    );
    h.press();
    h.h.send(tone(2));
    h.settle().await;
    // 松键前：第一段已在后台识别（说话还没结束）
    for _ in 0..200 {
        if !lens.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        tokio::task::yield_now().await;
    }
    assert_eq!(
        *lens.lock().unwrap(),
        vec![2 * RATE],
        "按住期间就开始识别已说完的部分"
    );
    h.h.send(tone(1));
    h.release(500);
    let src = src_of(h.wait_for(is_confirm).await);
    assert_eq!(src, "我觉得这个方案可以。我们下周再讨论。", "按序合并");
    assert_eq!(
        *lens.lock().unwrap(),
        vec![2 * RATE, RATE],
        "松键后只识别尾段，整句 3 秒没有再识别一遍"
    );
    assert_eq!(h.tr.calls(), 1);
}

/// 任一段识别失败 → 回退整句识别（准确率不降）。
#[tokio::test(start_paused = true)]
async fn failed_part_falls_back_to_whole_utterance() {
    let (mut h, lens) = mk(
        true,
        &[2 * RATE],
        &[
            (2 * RATE, Err("boom")),
            (RATE, Ok("尾巴")),
            (3 * RATE, Ok("整句识别的结果。")),
        ],
        vec![Step::ok("Whole.")],
    );
    h.press();
    h.h.send(tone(2));
    h.h.send(tone(1));
    h.release(500);
    let src = src_of(h.wait_for(is_confirm).await);
    assert_eq!(src, "整句识别的结果。");
    assert!(
        lens.lock().unwrap().contains(&(3 * RATE)),
        "回退后整段 3 秒被识别：{:?}",
        lens.lock().unwrap()
    );
}

/// 明显有声的段被识别成空 → 不可信，回退整句。
#[tokio::test(start_paused = true)]
async fn loud_part_recognised_as_empty_falls_back() {
    let (mut h, lens) = mk(
        true,
        &[2 * RATE],
        &[
            (2 * RATE, Ok("")),
            (RATE, Ok("尾巴")),
            (3 * RATE, Ok("完整的一句话。")),
        ],
        vec![Step::ok("Full.")],
    );
    h.press();
    h.h.send(tone(2));
    h.h.send(tone(1));
    h.release(500);
    assert_eq!(src_of(h.wait_for(is_confirm).await), "完整的一句话。");
    assert!(lens.lock().unwrap().contains(&(3 * RATE)));
}

/// 开关关闭：即使切分器给了切点也不增量，松键后整句识别一次（原行为）。
#[tokio::test(start_paused = true)]
async fn disabled_switch_keeps_whole_utterance_recognition() {
    let (mut h, lens) = mk(
        false,
        &[2 * RATE],
        &[(3 * RATE, Ok("整句。"))],
        vec![Step::ok("Whole.")],
    );
    h.press();
    h.h.send(tone(2));
    h.h.send(tone(1));
    h.release(500);
    assert_eq!(src_of(h.wait_for(is_confirm).await), "整句。");
    assert_eq!(*lens.lock().unwrap(), vec![3 * RATE]);
}

/// 没有切点（一口气说完）：就是整句识别，不多不少一次。
#[tokio::test(start_paused = true)]
async fn no_cut_means_plain_whole_recognition() {
    let (mut h, lens) = mk(
        true,
        &[],
        &[(3 * RATE, Ok("一口气说完。"))],
        vec![Step::ok("x")],
    );
    h.press();
    h.h.send(tone(3));
    h.release(500);
    assert_eq!(src_of(h.wait_for(is_confirm).await), "一口气说完。");
    assert_eq!(*lens.lock().unwrap(), vec![3 * RATE]);
}

/// 尾段是静音（说完又多按了一会儿）：不送引擎，直接用已识别的部分。
#[tokio::test(start_paused = true)]
async fn silent_tail_is_not_sent_to_the_engine() {
    let (mut h, lens) = mk(
        true,
        &[2 * RATE],
        &[(2 * RATE, Ok("说完了。"))],
        vec![Step::ok("Done.")],
    );
    h.press();
    h.h.send(tone(2));
    h.h.send(silence(1));
    h.release(500);
    assert_eq!(src_of(h.wait_for(is_confirm).await), "说完了。");
    assert_eq!(*lens.lock().unwrap(), vec![2 * RATE]);
}

/// 下一次按键不沿用上一次的段（换代）：第二次没有切点 → 整句。
#[tokio::test(start_paused = true)]
async fn next_recording_starts_with_a_clean_ledger() {
    let (mut h, lens) = mk(
        true,
        &[2 * RATE],
        &[
            (2 * RATE, Ok("第一句前半。")),
            (RATE, Ok("第一句后半。")),
            (RATE / 2, Ok("第二句。")),
        ],
        vec![Step::ok("A."), Step::ok("B.")],
    );
    h.press();
    h.h.send(tone(2));
    h.h.send(tone(1));
    h.release(500);
    assert_eq!(
        src_of(h.wait_for(is_confirm).await),
        "第一句前半。第一句后半。"
    );
    h.h.send(Input::Discard { utt_id: None });
    h.wait_phase(ptt_core::Phase::Idle).await;
    h.press();
    h.h.send(Harness::tone_frame(500));
    h.release(500);
    assert_eq!(src_of(h.wait_for(is_confirm).await), "第二句。");
    assert_eq!(lens.lock().unwrap().last(), Some(&(RATE / 2)));
}

/// 录音中途才把增量开关打开：切分器没见过前面的样本，位置会错位 → 这次录音不增量（整句识别），下次按键才生效。
#[tokio::test(start_paused = true)]
async fn switching_on_mid_recording_does_not_misalign_the_parts() {
    let (mut h, lens) = mk(
        false,
        &[2 * RATE],
        &[(3 * RATE, Ok("整句。"))],
        vec![Step::ok("Whole.")],
    );
    h.press();
    h.h.send(tone(1));
    let mut on = SpeakCfg::new("zh", "en");
    on.incremental = true;
    h.h.send(Input::Configure(Box::new(on)));
    h.h.send(tone(2));
    h.release(500);
    assert_eq!(src_of(h.wait_for(is_confirm).await), "整句。");
    assert_eq!(*lens.lock().unwrap(), vec![3 * RATE], "整句识别一次");
}
