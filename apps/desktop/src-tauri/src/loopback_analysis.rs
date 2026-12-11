//! 闭环自测的音频分析（纯函数，N-230，spec/audio-pipeline.md §16）：逐窗口 RMS、连续性（中途断流）、首尾丢失、响度。
//!
//! 三处共用同一份判定，口径一致：① e2e 闭环测试（`tests/e2e_closed_loop.rs`，无设备，抓虚拟麦写入端）；
//! ② `scripts/closed-loop-test.sh`（跑 ①并汇总红黄绿）；③ 软件内“一键闭环自测”（`preflight::run_closed_loop`，从 BlackHole 输入端真实录回）。
//! 隐私：只算数值（dBFS/毫秒），不含任何识别/翻译文本；导出的 WAV 只写本地。

use serde::Serialize;

/// 分析窗口（毫秒）。
pub const WINDOW_MS: u64 = 100;
/// 判“有声”的窗口 RMS 下限（dBFS）。测试语音/正弦远高于此；环境底噪与数字静音低于此。
pub const ACTIVE_FLOOR_DBFS: f32 = -50.0;
/// 峰值低于此视为“太小声”（黄）。
pub const QUIET_PEAK_DBFS: f32 = -30.0;
/// 期望有声区间内允许的最长缺口（毫秒）。人声自然停顿不在“期望连续有声”的合成信号里，所以只容一个窗口的边界抖动。
pub const MAX_GAP_MS: u64 = 150;
/// 开头允许的启动延迟（毫秒）：超过则判“开头被吞”。
pub const MAX_HEAD_LOSS_MS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Green,
    Yellow,
    Red,
}

/// 期望“整段连续有声”的区间 [start_ms, end_ms)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub rate: u32,
    pub duration_ms: u64,
    /// 每 100ms 窗口的 RMS（dBFS，静音 = -120）。
    pub windows_dbfs: Vec<f32>,
    pub peak_dbfs: f32,
    pub rms_dbfs: f32,
    pub first_active_ms: Option<u64>,
    pub last_active_ms: Option<u64>,
    /// 有声窗口占比 0..=1。
    pub active_ratio: f32,
}

fn db(x: f64) -> f32 {
    if x <= 1e-6 {
        -120.0
    } else {
        (20.0 * x.log10()) as f32
    }
}

/// 逐窗口分析（单声道 f32）。
pub fn analyze(samples: &[f32], rate: u32) -> Analysis {
    let win = (u64::from(rate) * WINDOW_MS / 1000).max(1) as usize;
    let mut windows = Vec::new();
    let mut peak = 0f32;
    let mut sum_sq = 0f64;
    for chunk in samples.chunks(win) {
        let mut s = 0f64;
        for &x in chunk {
            peak = peak.max(x.abs());
            s += f64::from(x) * f64::from(x);
        }
        sum_sq += s;
        windows.push(db((s / chunk.len() as f64).sqrt()));
    }
    let active: Vec<usize> = windows
        .iter()
        .enumerate()
        .filter(|(_, w)| **w > ACTIVE_FLOOR_DBFS)
        .map(|(i, _)| i)
        .collect();
    let ms = |i: usize| i as u64 * WINDOW_MS;
    Analysis {
        rate,
        duration_ms: samples.len() as u64 * 1000 / u64::from(rate.max(1)),
        peak_dbfs: db(f64::from(peak)),
        rms_dbfs: db((sum_sq / samples.len().max(1) as f64).sqrt()),
        first_active_ms: active.first().map(|&i| ms(i)),
        last_active_ms: active.last().map(|&i| ms(i) + WINDOW_MS),
        active_ratio: if windows.is_empty() {
            0.0
        } else {
            active.len() as f32 / windows.len() as f32
        },
        windows_dbfs: windows,
    }
}

/// 期望区间内的缺口（连续静音窗口段，毫秒区间），只返回超过 `MAX_GAP_MS` 的。
pub fn gaps(a: &Analysis, expected: &[Span]) -> Vec<Span> {
    let mut out = Vec::new();
    for e in expected {
        let (lo, hi) = (e.start_ms / WINDOW_MS, e.end_ms.div_ceil(WINDOW_MS));
        let mut run: Option<u64> = None;
        for i in lo..hi {
            let quiet = a
                .windows_dbfs
                .get(i as usize)
                .is_none_or(|w| *w <= ACTIVE_FLOOR_DBFS);
            match (quiet, run) {
                (true, None) => run = Some(i),
                (false, Some(s)) => {
                    push_gap(&mut out, s, i);
                    run = None;
                }
                _ => {}
            }
        }
        if let Some(s) = run {
            push_gap(&mut out, s, hi);
        }
    }
    out
}

fn push_gap(out: &mut Vec<Span>, from_win: u64, to_win: u64) {
    let (s, e) = (from_win * WINDOW_MS, to_win * WINDOW_MS);
    if e - s > MAX_GAP_MS {
        out.push(Span {
            start_ms: s,
            end_ms: e,
        });
    }
}

/// 判定结论（白话，`code` 供界面/脚本分支，不含文本内容）。
#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    pub level: Level,
    /// `ok` | `no_signal` | `cut_off` | `head_lost` | `gap` | `too_quiet`
    pub code: &'static str,
    pub text: String,
    pub next_step: String,
    pub peak_dbfs: f32,
    pub gaps_ms: Vec<(u64, u64)>,
}

/// 对“应整段连续有声”的信号下结论。`expected` 为空 = 整段都应有声。
pub fn judge(a: &Analysis, expected: &[Span]) -> Verdict {
    let whole = [Span {
        start_ms: 0,
        end_ms: a.duration_ms,
    }];
    let exp = if expected.is_empty() {
        &whole[..]
    } else {
        expected
    };
    let g = gaps(a, exp);
    let gaps_ms: Vec<(u64, u64)> = g.iter().map(|s| (s.start_ms, s.end_ms)).collect();
    let mk = |level, code, text: &str, next: &str| Verdict {
        level,
        code,
        text: text.into(),
        next_step: next.into(),
        peak_dbfs: a.peak_dbfs,
        gaps_ms: gaps_ms.clone(),
    };
    let Some(first) = a.first_active_ms else {
        return mk(
            Level::Red,
            "no_signal",
            "从虚拟麦克风里一点声音都没录到。",
            "确认已安装并选中 BlackHole 2ch；系统“声音”设置里它不要被静音；再重试。",
        );
    };
    let exp_start = exp.first().map_or(0, |s| s.start_ms);
    if first > exp_start + MAX_HEAD_LOSS_MS {
        return mk(
            Level::Red,
            "head_lost",
            "开头一段声音被吞了（虚拟麦启动太慢或被重采样/降噪丢掉）。",
            "把这份分析导出给开发排查；会前先点一次自测预热设备。",
        );
    }
    let Some(gap) = g.first() else {
        return if a.peak_dbfs < QUIET_PEAK_DBFS {
            mk(
                Level::Yellow,
                "too_quiet",
                "录到了声音，但整体偏小。",
                "检查系统里 BlackHole 的输入音量与会议软件的麦克风音量。",
            )
        } else {
            mk(
                Level::Green,
                "ok",
                "整段声音连续、响度正常，没有中途断流。",
                "",
            )
        };
    };
    if gap.end_ms >= exp.last().map_or(0, |s| s.end_ms).saturating_sub(WINDOW_MS) {
        mk(
            Level::Red,
            "cut_off",
            "开头有声，后面一直安静了：声音中途断了，之后再没有恢复。",
            "看日志里 “passthrough” 与 “sink” 行（设备丢失/采样率变化/暂停原因），或重启应用后再测。",
        )
    } else {
        mk(
            Level::Red,
            "gap",
            "声音中途出现了断档，之后又恢复了。",
            "多半是设备采样率切换（蓝牙耳机）或写入缓冲不足；导出分析给开发。",
        )
    }
}

/// 指定频率的能量占比 0..=1（Goertzel）：确认录回的是“注入的原声”而不是底噪/合成译音（相关性断言）。
/// 只统计 `spans` 内的样本（空 = 全段）。
pub fn tone_fraction(samples: &[f32], rate: u32, hz: f32, spans: &[Span]) -> f32 {
    let (mut tone, mut total) = (0f64, 0f64);
    let w = 2.0 * std::f64::consts::PI * f64::from(hz) / f64::from(rate);
    let coeff = 2.0 * w.cos();
    // 逐 100ms 窗口各算一次再累加：块到达时刻的抖动会让整段相位不连续，整段一次性 Goertzel 会被误判成“不是这个音”。
    let win = (rate / 10).max(1) as usize;
    let mut seg = |from: usize, to: usize| {
        let all = &samples[from.min(samples.len())..to.min(samples.len())];
        for x in all.chunks(win) {
            if x.len() < win / 2 {
                continue;
            }
            let (mut s1, mut s2) = (0f64, 0f64);
            for &v in x {
                let s0 = f64::from(v) + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
            // 纯正弦（幅度 A，N 点）：Goertzel 功率 = (A·N/2)²，Σx² = A²·N/2 ⇒ 2·power/N ≈ Σx²。
            tone += 2.0 * power / x.len() as f64;
            total += x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
        }
    };
    let ms = |m: u64| (m * u64::from(rate) / 1000) as usize;
    if spans.is_empty() {
        seg(0, samples.len());
    } else {
        for sp in spans {
            seg(ms(sp.start_ms), ms(sp.end_ms));
        }
    }
    if total <= 1e-9 {
        0.0
    } else {
        (tone / total).clamp(0.0, 1.0) as f32
    }
}

/// 链路上的一环（先后顺序即信号流向）。
#[derive(Debug, Clone, Serialize)]
pub struct Stage {
    pub name: &'static str,
    pub level: Level,
    pub detail: String,
}

/// 各环的现场事实（由 e2e 夹具或软件内自测填）。`None` = 这一环在当前场景不适用/未测。
#[derive(Debug, Clone, Default)]
pub struct StageFacts {
    pub mic_open: Option<bool>,
    pub mic_frames: Option<u64>,
    /// 期望有声区间内直通决策处于“直通中”的时间占比；占比不足时最常见的暂停/关闭原因。
    pub passing_ratio: Option<f32>,
    pub blocked_by: Option<String>,
    /// 写入虚拟麦的时长 / 期望有声总时长。
    pub written_ratio: Option<f32>,
    /// 期望区间内注入频率的能量占比（原声相关性）。
    pub tone_fraction: Option<f32>,
}

/// 逐环诊断：麦克风采集 → 直通决策 → 写入虚拟麦 → 降噪/门限(原声能量) → 回采连续性。
pub fn diagnose(f: &StageFacts, a: &Analysis, expected: &[Span]) -> Vec<Stage> {
    let st = |name, level, detail: String| Stage {
        name,
        level,
        detail,
    };
    let g = Level::Green;
    let r = Level::Red;
    let mut v = vec![match (f.mic_open, f.mic_frames) {
        (None, _) => st("麦克风采集", g, "本场景由软件注入语音，未测".into()),
        (Some(false), _) => st("麦克风采集", r, "麦克风没有打开（权限/设备/被占用）".into()),
        (Some(true), Some(0)) => st("麦克风采集", r, "麦克风开着但没有收到任何音频帧".into()),
        _ => st("麦克风采集", g, "麦克风打开且持续出帧".into()),
    }];
    v.push(match f.passing_ratio {
        None => st("直通决策", g, "未测".into()),
        Some(x) if x >= 0.9 => st("直通决策", g, "说话期间一直处于“直通中”".into()),
        Some(x) => st(
            "直通决策",
            r,
            format!(
                "说话期间只有 {:.0}% 的时间在直通；被暂停/关闭的原因：{}",
                x * 100.0,
                f.blocked_by.as_deref().unwrap_or("未知")
            ),
        ),
    });
    v.push(match f.written_ratio {
        None => st("写入虚拟麦", g, "未测".into()),
        Some(x) if x >= 0.8 => st("写入虚拟麦", g, "原声数据持续写进虚拟麦".into()),
        Some(x) => st(
            "写入虚拟麦",
            r,
            format!(
                "写进虚拟麦的数据只有应有的 {:.0}%（设备丢失/重试退避/打不开）",
                x * 100.0
            ),
        ),
    });
    v.push(match f.tone_fraction {
        None => st("降噪/门限(原声能量)", g, "未测".into()),
        Some(t) if t >= 0.4 => st(
            "降噪/门限(原声能量)",
            g,
            "录回的声音确是注入的原声（相关性高）".into(),
        ),
        Some(t) => st(
            "降噪/门限(原声能量)",
            r,
            format!(
                "录回的声音里原声成分只占 {:.0}%：被削弱、替换，或只剩别的声音（如译音）",
                t * 100.0
            ),
        ),
    });
    let j = judge(a, expected);
    let detail = if j.level == Level::Green {
        j.text
    } else {
        format!("{}（缺口 {:?} 毫秒）", j.text, j.gaps_ms)
    };
    v.push(st("回采连续性", j.level, detail));
    v
}

/// 第一个红色环（出错环节）；全绿 = None。
pub fn first_failed(stages: &[Stage]) -> Option<&Stage> {
    stages.iter().find(|s| s.level == Level::Red)
}

/// 单声道 f32 → 16-bit WAV（仅本地诊断用）。
pub fn write_wav(path: &std::path::Path, samples: &[f32], rate: u32) -> Result<(), hound::Error> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec)?;
    for &s in samples {
        w.write_sample((s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16)?;
    }
    w.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(ms: u64, amp: f32) -> Vec<f32> {
        (0..(24 * ms) as usize)
            .map(|i| amp * (i as f32 * 0.1).sin())
            .collect()
    }

    #[test]
    fn continuous_tone_is_green() {
        let a = analyze(&tone(3000, 0.3), 24_000);
        assert_eq!(judge(&a, &[]).code, "ok");
    }

    #[test]
    fn silence_after_start_is_cut_off() {
        let mut s = tone(500, 0.3);
        s.extend(vec![0.0; 24 * 2500]);
        let v = judge(&analyze(&s, 24_000), &[]);
        assert_eq!((v.code, v.level), ("cut_off", Level::Red));
    }

    #[test]
    fn middle_hole_is_gap_and_silent_head_is_head_lost() {
        let mut s = tone(1000, 0.3);
        s.extend(vec![0.0; 24 * 600]);
        s.extend(tone(1000, 0.3));
        assert_eq!(judge(&analyze(&s, 24_000), &[]).code, "gap");
        let mut h = vec![0.0; 24 * 800];
        h.extend(tone(1000, 0.3));
        assert_eq!(judge(&analyze(&h, 24_000), &[]).code, "head_lost");
    }

    #[test]
    fn all_zero_is_no_signal_and_faint_is_yellow() {
        assert_eq!(
            judge(&analyze(&vec![0.0; 24_000], 24_000), &[]).code,
            "no_signal"
        );
        let v = judge(&analyze(&tone(1000, 0.01), 24_000), &[]);
        assert_eq!((v.code, v.level), ("too_quiet", Level::Yellow));
    }

    #[test]
    fn tone_fraction_separates_injected_tone_from_other_sound() {
        let a = tone(1000, 0.3);
        let hz = 0.1 * 24_000.0 / (2.0 * std::f32::consts::PI);
        assert!(tone_fraction(&a, 24_000, hz, &[]) > 0.9);
        let other: Vec<f32> = (0..24_000).map(|i| 0.3 * (i as f32 * 0.37).sin()).collect();
        assert!(tone_fraction(&other, 24_000, hz, &[]) < 0.1);
    }

    #[test]
    fn diagnose_points_at_the_first_failing_stage() {
        let a = analyze(&tone(1000, 0.3), 24_000);
        let f = StageFacts {
            mic_open: Some(true),
            mic_frames: Some(50),
            passing_ratio: Some(0.3),
            blocked_by: Some("self_loop".into()),
            ..StageFacts::default()
        };
        let s = diagnose(&f, &a, &[]);
        assert_eq!(first_failed(&s).unwrap().name, "直通决策");
    }

    #[test]
    fn designed_silence_outside_expected_spans_is_not_a_gap() {
        let mut s = tone(1000, 0.3);
        s.extend(vec![0.0; 24 * 1000]);
        s.extend(tone(1000, 0.3));
        let exp = [
            Span {
                start_ms: 0,
                end_ms: 1000,
            },
            Span {
                start_ms: 2000,
                end_ms: 3000,
            },
        ];
        assert_eq!(judge(&analyze(&s, 24_000), &exp).code, "ok");
    }
}
