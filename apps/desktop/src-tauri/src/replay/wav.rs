//! 录音 WAV 的读取、格式校验与流式分段（票 #135）。
//!
//! 只接受 WAV：16 kHz、单声道、16-bit PCM 或 32-bit float。压缩容器与其它采样率直接拒绝，
//! 不引入解码依赖（`hound` 已是 app crate 的依赖）。
//! 分段走与实时链路同一个 [`ptt_audio::Segmenter`]，因此同一 PCM + 同一 `VadConfig` 的边界逐样本一致。

use std::collections::VecDeque;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use ptt_audio::{Segment, Segmenter, VadConfig, VadEngine};

use super::{ReplayError, REPLAY_SAMPLE_RATE};

/// 每次从 WAV 读出的样本数。与采集帧无关：`Segmenter` 自行按 VAD 帧切分。
const READ_CHUNK: usize = 1600;

/// WAV 头信息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    /// 每声道总样本数。
    pub frames: u64,
}

impl WavInfo {
    pub fn duration_ms(self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        self.frames.saturating_mul(1000) / u64::from(self.sample_rate)
    }
}

fn ext_is_wav(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
}

fn not_wav(path: &Path) -> ReplayError {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("未知格式");
    ReplayError::UnsupportedFormat(format!(
        "{ext}：只支持 WAV（16 kHz 单声道 16-bit PCM 或 float32）"
    ))
}

/// 校验一个已经打开的 WAV 读取器（`probe_wav` 与 [`PcmStream`] 共用，避免校验一份、解码另一份）。
fn verify_reader(reader: &hound::WavReader<BufReader<File>>) -> Result<WavInfo, ReplayError> {
    let spec = reader.spec();
    let layout_ok = spec.channels == 1
        && spec.sample_rate == REPLAY_SAMPLE_RATE
        && matches!(
            (spec.sample_format, spec.bits_per_sample),
            (hound::SampleFormat::Int, 16) | (hound::SampleFormat::Float, 32)
        );
    if !layout_ok {
        return Err(ReplayError::UnsupportedFormat(format!(
            "{} Hz / {} 声道 / {} bit",
            spec.sample_rate, spec.channels, spec.bits_per_sample
        )));
    }
    Ok(WavInfo {
        sample_rate: spec.sample_rate,
        channels: spec.channels,
        bits_per_sample: spec.bits_per_sample,
        frames: u64::from(reader.duration()),
    })
}

/// 读 WAV 头并校验格式。非 WAV、非 16 kHz 单声道、非 16-bit PCM/32-bit float 都返回
/// [`ReplayError::UnsupportedFormat`]，消息直接点名“WAV”。
pub fn probe_wav(path: &Path) -> Result<WavInfo, ReplayError> {
    if !ext_is_wav(path) {
        return Err(not_wav(path));
    }
    let reader = hound::WavReader::open(path)
        .map_err(|_| ReplayError::UnsupportedFormat("不是有效的 WAV 文件".to_string()))?;
    verify_reader(&reader)
}

/// 流式 PCM 读取：一次只持有一小块样本，不把整段录音读进内存（OFF-7）。
pub struct PcmStream {
    reader: hound::WavReader<BufReader<File>>,
    float: bool,
    buf: Vec<f32>,
}

impl PcmStream {
    pub fn open(path: &Path) -> Result<Self, ReplayError> {
        if !ext_is_wav(path) {
            return Err(not_wav(path));
        }
        // 校验与解码用同一个读取器：两次打开之间文件被换掉也不会绕过布局检查。
        let reader = hound::WavReader::open(path).map_err(|_| ReplayError::Decode)?;
        let info = verify_reader(&reader)?;
        Ok(Self {
            reader,
            float: info.bits_per_sample == 32,
            buf: Vec::with_capacity(READ_CHUNK),
        })
    }

    /// 读出下一块单声道 f32 样本；返回 0 表示流结束。
    pub fn next_chunk(&mut self, out: &mut Vec<f32>) -> Result<usize, ReplayError> {
        out.clear();
        if self.float {
            for s in self.reader.samples::<f32>().take(READ_CHUNK) {
                out.push(s.map_err(|_| ReplayError::Decode)?);
            }
        } else {
            for s in self.reader.samples::<i16>().take(READ_CHUNK) {
                let v = s.map_err(|_| ReplayError::Decode)?;
                out.push(f32::from(v) / 32768.0);
            }
        }
        Ok(out.len())
    }

    /// 复用内部缓冲读一块（供分段器用）。
    pub fn next_into_buf(&mut self) -> Result<usize, ReplayError> {
        let mut chunk = std::mem::take(&mut self.buf);
        let n = self.next_chunk(&mut chunk)?;
        self.buf = chunk;
        Ok(n)
    }

    pub fn buf(&self) -> &[f32] {
        &self.buf
    }
}

/// 把整段 WAV 按 [`Segmenter`] 切句，逐句产出；内存只保留当前一句与不到一帧的尾巴。
pub struct WavSegments<E: VadEngine> {
    stream: PcmStream,
    seg: Segmenter<E>,
    ready: VecDeque<Segment>,
    flushed: bool,
}

impl<E: VadEngine> WavSegments<E> {
    pub fn new(path: &Path, engine: E, cfg: VadConfig) -> Result<Self, ReplayError> {
        let seg = Segmenter::new(engine, cfg).map_err(|_| ReplayError::Decode)?;
        Ok(Self {
            stream: PcmStream::open(path)?,
            seg,
            ready: VecDeque::new(),
            flushed: false,
        })
    }

    /// 下一句；`Ok(None)` = 已到流末尾。
    pub fn next_segment(&mut self) -> Result<Option<Segment>, ReplayError> {
        loop {
            if let Some(s) = self.ready.pop_front() {
                return Ok(Some(s));
            }
            if self.flushed {
                return Ok(None);
            }
            let n = self.stream.next_into_buf()?;
            if n == 0 {
                self.flushed = true;
                for s in self.seg.flush() {
                    self.ready.push_back(s);
                }
                continue;
            }
            let chunk = self.stream.buf();
            let out = self.seg.push(chunk).map_err(|_| ReplayError::Decode)?;
            for s in out {
                self.ready.push_back(s);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp_wav(name: &str, spec: hound::WavSpec, samples: &[f32]) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ptt-replay-wav-{}-{}", std::process::id(), name));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(name);
        let mut w = hound::WavWriter::create(&path, spec).expect("wav");
        for s in samples {
            match spec.sample_format {
                hound::SampleFormat::Float => w.write_sample(*s).expect("write"),
                hound::SampleFormat::Int => {
                    w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16)
                        .expect("write");
                }
            }
        }
        w.finalize().expect("finalize");
        path
    }

    fn spec() -> hound::WavSpec {
        hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        }
    }

    #[test]
    fn probe_rejects_non_wav_extension_naming_wav() {
        let dir = std::env::temp_dir().join(format!("ptt-replay-x-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let p = dir.join("a.mp3");
        std::fs::write(&p, b"not audio").expect("write");
        let e = probe_wav(&p).expect_err("非 WAV 必须拒绝");
        let msg = e.to_string();
        assert!(msg.contains("WAV"), "必须点名支持的格式：{msg}");
        assert!(msg.contains("mp3"), "应带上实际收到的格式：{msg}");
    }

    #[test]
    fn probe_rejects_wrong_layout_with_clear_message() {
        let mut s = spec();
        s.sample_rate = 48_000;
        let p = tmp_wav("48k.wav", s, &[0.0; 480]);
        let e = probe_wav(&p).expect_err("48 kHz 不支持");
        assert!(e.to_string().contains("WAV"));
        assert!(e.to_string().contains("48000"));
    }

    #[test]
    fn stream_reads_all_samples_and_float_wav_works() {
        let mut s = spec();
        s.bits_per_sample = 32;
        s.sample_format = hound::SampleFormat::Float;
        let p = tmp_wav("float.wav", s, &[0.25, -0.5, 0.0]);
        let info = probe_wav(&p).expect("probe");
        assert_eq!((info.sample_rate, info.channels), (16_000, 1));
        let mut st = PcmStream::open(&p).expect("open");
        let mut out = Vec::new();
        assert_eq!(st.next_chunk(&mut out).expect("read"), 3);
        assert!((out[0] - 0.25).abs() < 1e-6);
        assert_eq!(st.next_chunk(&mut out).expect("eof"), 0);
    }
}
