//! N-1111 句尾宽限 / N-1112 短段合并：真实 actor + VAD + 状态机 + fake 识别/翻译。
//! 只断言句数、调用次数与合并后的原文行，不涉及任何真实音频内容。

use super::*;

/// 拼一段 PCM：`(幅度, 毫秒)` 依次拼接（0.0 = 静音，0.3 = 语音；EnergyVAD 只看 RMS）。
fn pcm(parts: &[(f32, usize)]) -> Vec<f32> {
    let mut out = Vec::new();
    for (amp, ms) in parts {
        out.extend(std::iter::repeat_n(*amp, 16_000 * ms / 1000));
    }
    out
}

/// 说话 → 0.5s 句中停顿 → 继续说完 → 1.2s 句尾静音：宽限 0.4s 让停顿不切句，只翻一次。
#[tokio::test]
async fn mid_sentence_pause_is_not_cut_and_translates_once() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["one long sentence here"])),
        ok_steps(1),
    ));
    rig.start_session().await;
    rig.play(&pcm(&[
        (0.0, 300),
        (0.3, 600),
        (0.0, 500),
        (0.3, 600),
        (0.0, 1_200),
    ]))
    .await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "0.5s 停顿不得切句；实际 {} 句",
        rig.sink.finals().len()
    );
    assert_eq!(rig.tr.calls(), 1, "长句只翻一次");
    assert_eq!(
        rig.sink.finals()[0].raw,
        Secret("one long sentence here".into())
    );
}

/// 两句各带 1.2s 间隔（> 0.8s 有效句尾）仍分成两句、各翻一次。
#[tokio::test]
async fn real_sentence_gap_stays_two_translations() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["first sentence.", "second sentence."])),
        ok_steps(2),
    ));
    rig.start_session().await;
    rig.play(&pcm(&[
        (0.0, 300),
        (0.3, 700),
        (0.0, 1_200),
        (0.3, 700),
        (0.0, 1_200),
    ]))
    .await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "两句应分开；实际 {} 句",
        rig.sink.finals().len()
    );
    assert_eq!(rig.tr.calls(), 2);
}

/// N-1112：两个无句末标点的短段、同一说话人、间隔在合并窗口内 → 合成一个翻译单元、一行字幕。
#[tokio::test]
async fn unpunctuated_short_segments_merge_into_one_translation() {
    let mut o = RigOpts::new(
        Box::new(script(&["hello world", "again here"])),
        ok_steps(1),
    );
    o.config_patch = Some(serde_json::json!({"listen": {"merge_gap_ms": 1_000}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&pcm(&[
        (0.0, 300),
        (0.3, 700),
        (0.0, 1_200),
        (0.3, 700),
        (0.0, 1_600),
    ]))
    .await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "无标点短段应合并为一句；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(rig.tr.calls(), 1, "合并后只翻一次");
    assert_eq!(
        rig.sink.finals()[0].raw,
        Secret("hello world again here".into()),
        "合并后的原文是一行"
    );
}

/// AC-03 回归：`perf.diarization="off"` 时生产仍然构造 `Some(DiarTagger)`（`Diarizer::new` off 档也成功）。
/// 只看 `tagger.is_some()` 会误判「标注开着」，把必须合并的短段拆开各翻一次；关标注必须保留配置的合并窗口。
#[tokio::test]
async fn labeling_off_keeps_short_segment_merge() {
    let mut o = RigOpts::new(
        Box::new(script(&["hello world", "again here"])),
        ok_steps(1),
    );
    o.tagger = Some(Arc::new(crate::listen::fakes::OffTagger));
    o.config_patch = Some(serde_json::json!({"listen": {"merge_gap_ms": 1_000}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&pcm(&[
        (0.0, 300),
        (0.3, 700),
        (0.0, 1_200),
        (0.3, 700),
        (0.0, 1_600),
    ]))
    .await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "关标注不得关掉短段合并；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(rig.tr.calls(), 1, "合并后只翻一次");
    assert_eq!(
        rig.sink.finals()[0].raw,
        Secret("hello world again here".into())
    );
}

/// N-1112：间隔超过合并窗口（>1s）→ 不合并，两句各翻一次。
#[tokio::test]
async fn unpunctuated_segments_beyond_window_do_not_stick() {
    let mut o = RigOpts::new(
        Box::new(script(&["hello world", "again here"])),
        ok_steps(2),
    );
    o.config_patch = Some(serde_json::json!({"listen": {"merge_gap_ms": 1_000}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&pcm(&[
        (0.0, 300),
        (0.3, 700),
        (0.0, 2_000),
        (0.3, 700),
        (0.0, 1_600),
    ]))
    .await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "超过窗口不得粘连；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(rig.tr.calls(), 2);
}

/// 回归（票 68 后续）：识别返回时音频时间线已经越过合并窗口（句后静音播完、没有下一段）
/// → 必须立刻释放翻译，不能白等 `merge_gap_ms + MERGE_STALL_TIMEOUT` 的兜底定时器。
/// 否则旁听翻译的超时/失败路径会被合并暂缓推迟，字幕迟迟不出。
#[tokio::test]
async fn merge_window_already_passed_releases_immediately() {
    /// 慢识别：让 actor 先把句后静音全部吃进时间线，识别结果才回来。
    struct SlowAsr(&'static str);
    impl crate::listen::ports::ListenAsr for SlowAsr {
        fn transcribe(
            &mut self,
            _: &[f32],
            _: u32,
        ) -> Result<crate::listen::ports::AsrOut, ptt_asr::AsrError> {
            std::thread::sleep(Duration::from_millis(300));
            Ok(crate::listen::ports::AsrOut {
                text: self.0.into(),
                lang: Some("<|en|>".into()),
            })
        }
    }
    struct SlowAsrFactory(&'static str);
    impl crate::listen::ports::AsrFactory for SlowAsrFactory {
        fn create(&self) -> Result<Box<dyn crate::listen::ports::ListenAsr>, ptt_asr::AsrError> {
            Ok(Box::new(SlowAsr(self.0)))
        }
    }

    let mut o = RigOpts::new(Box::new(SlowAsrFactory("hello world")), ok_steps(1));
    o.config_patch = Some(serde_json::json!({"listen": {"merge_gap_ms": 1_000}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    // 说话 0.7s + 句后静音 1.6s（> merge_gap 1s）：识别返回时窗口已在音频时间线上越过。
    rig.play(&pcm(&[(0.0, 300), (0.3, 700), (0.0, 1_600)]))
        .await;
    // 旧的兜底定时器要等 1s（窗口）+1s（stall）=2s；窗口已过时应几乎立刻出定稿。
    assert!(
        wait_until(1, || rig.sink.finals().len() == 1).await,
        "合并窗口已过应立刻释放翻译，不得等兜底定时器；实际 {:?}",
        rig.sink.finals()
    );
    assert_eq!(rig.tr.calls(), 1, "没合并的句子只翻一次");
}
