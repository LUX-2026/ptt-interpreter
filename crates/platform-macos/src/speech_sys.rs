//! `SpeechBackend` 的 macOS 真实实现（AVFAudio `AVSpeechSynthesizer`）。**真机未验证**。
#![allow(unsafe_code)]

use crate::speech::{RawChunk, SpeechBackend};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_avf_audio::{
    AVAudioBuffer, AVAudioPCMBuffer, AVSpeechSynthesisVoice, AVSpeechSynthesizer,
    AVSpeechUtterance, AVSpeechUtteranceDefaultSpeechRate, AVSpeechUtteranceMaximumSpeechRate,
    AVSpeechUtteranceMinimumSpeechRate,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop, NSString};
use ptt_platform::{PResult, PlatformError, SystemVoice};
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub struct NativeSpeechBackend;

/// 单次合成的总时限与相邻缓冲的最大间隔（超时按失败，交给上层降级）。
const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);

/// 读出缓冲：frameLength==0 表示结束（返回 `Ok(None)`）。
unsafe fn read_buffer(buf: &AVAudioBuffer) -> Option<RawChunk> {
    let obj: &AnyObject = buf.as_ref();
    let pcm = obj.downcast_ref::<AVAudioPCMBuffer>()?;
    let frames = pcm.frameLength() as usize;
    if frames == 0 {
        return None;
    }
    let fmt = pcm.format();
    let rate = fmt.sampleRate().round() as u32;
    let nch = fmt.channelCount() as usize;
    let mut channels = Vec::with_capacity(nch);
    let fptr = pcm.floatChannelData();
    if !fptr.is_null() {
        for c in 0..nch {
            let p = (*fptr.add(c)).as_ptr();
            channels.push(std::slice::from_raw_parts(p, frames).to_vec());
        }
    } else {
        let iptr = pcm.int16ChannelData();
        if iptr.is_null() {
            return Some(RawChunk {
                sample_rate: rate,
                channels: Vec::new(),
            });
        }
        for c in 0..nch {
            let p = (*iptr.add(c)).as_ptr();
            let s = std::slice::from_raw_parts(p, frames);
            channels.push(s.iter().map(|&x| f32::from(x) / 32768.0).collect());
        }
    }
    Some(RawChunk {
        sample_rate: rate,
        channels,
    })
}

impl SpeechBackend for NativeSpeechBackend {
    fn voices(&self) -> PResult<Vec<SystemVoice>> {
        let list = unsafe { AVSpeechSynthesisVoice::speechVoices() };
        Ok(list
            .iter()
            .map(|v| unsafe {
                SystemVoice {
                    id: v.identifier().to_string(),
                    name: v.name().to_string(),
                    lang: v.language().to_string(),
                }
            })
            .collect())
    }

    fn rate_range(&self) -> (f32, f32, f32) {
        unsafe {
            (
                AVSpeechUtteranceMinimumSpeechRate,
                AVSpeechUtteranceDefaultSpeechRate,
                AVSpeechUtteranceMaximumSpeechRate,
            )
        }
    }

    fn render(&self, text: &str, voice_id: &str, rate: f32) -> PResult<Vec<RawChunk>> {
        let voice =
            unsafe { AVSpeechSynthesisVoice::voiceWithIdentifier(&NSString::from_str(voice_id)) }
                .ok_or_else(|| PlatformError::DeviceNotFound(format!("voice {voice_id}")))?;
        let utterance: Retained<AVSpeechUtterance> =
            unsafe { AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str(text)) };
        unsafe {
            utterance.setVoice(Some(&voice));
            utterance.setRate(rate);
        }
        // 缓冲回调可能在任意线程；用 mpsc 把数据交回本线程。None = 结束标记（空缓冲）。
        let (tx, rx) = mpsc::channel::<Option<RawChunk>>();
        let block = RcBlock::new(move |b: NonNull<AVAudioBuffer>| {
            let chunk = unsafe { read_buffer(b.as_ref()) };
            let _ = tx.send(chunk);
        });
        let synth = unsafe { AVSpeechSynthesizer::new() }; // 合成期间必须持有
        unsafe {
            synth.writeUtterance_toBufferCallback(&utterance, &*block as *const _ as *mut _);
        }
        let start = Instant::now();
        let mut out = Vec::new();
        loop {
            let left = TOTAL_TIMEOUT.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err(PlatformError::Os("系统朗读合成超时".into()));
            }
            match recv_pumping(&rx, IDLE_TIMEOUT.min(left)) {
                Some(Some(c)) => out.push(c),
                Some(None) => return Ok(out),
                None => return Err(PlatformError::Os("系统朗读缓冲回调无响应".into())),
            }
        }
    }
}

/// 等下一个缓冲。在主线程上调用时必须自己泵 run loop（AVSpeechSynthesizer 的回调可能派发到主队列，
/// 否则永远收不到）；非主线程则阻塞等待（应用主线程的 run loop 正常运转）。超时返回 `None`。
fn recv_pumping(
    rx: &mpsc::Receiver<Option<RawChunk>>,
    timeout: Duration,
) -> Option<Option<RawChunk>> {
    if MainThreadMarker::new().is_none() {
        return rx.recv_timeout(timeout).ok();
    }
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(v) = rx.try_recv() {
            return Some(v);
        }
        let until = NSDate::dateWithTimeIntervalSinceNow(0.02);
        NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &until);
    }
    None
}
