use std::path::Path;
use std::sync::Arc;

use ptt_core::ErrorCode;
use ptt_platform::mock::MockSystemSpeech;
use ptt_platform::PlatformError;

use super::*;
use crate::numeric_norm::ReadingStyle;
use crate::playback::{Clock, ManualClock};

fn units(s: &str) -> usize {
    s.chars()
        .map(|c| if (c as u32) >= 0x2E80 { 2 } else { 1 })
        .sum()
}

fn req(text: &str, lang: &str) -> SynthRequest {
    SynthRequest {
        text: text.into(),
        lang: lang.into(),
        voice: None,
        speed: 1.0,
    }
}

mod chunk;
mod engines;
mod kokoro;
mod router;
