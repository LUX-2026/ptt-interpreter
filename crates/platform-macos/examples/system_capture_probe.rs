//! 真机探针：起系统声音采集 N 秒，打印帧数/峰值/事件（不含音频内容）。
//! 运行：`cargo run -p ptt-platform-macos --example system_capture_probe -- 8`，同时另开终端放一段声音（如 `afplay`）。
//! 用于判定“系统声音是否真的在出数据”（权限被拒时 tap 能建成但数据全零）。

#[cfg(target_os = "macos")]
fn main() {
    use ptt_platform::{CaptureOpts, SystemAudioCapture};
    use std::time::{Duration, Instant};

    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(8);
    {
        use ptt_platform::SystemAudioPermProbe;
        println!(
            "tcc preflight (本进程的责任方): {:?}",
            ptt_platform_macos::system_audio_perm_probe().preflight()
        );
    }
    let cap = ptt_platform_macos::system_audio_capture();
    let mut frames = cap.frames();
    let mut events = cap.events();
    // 第二个参数 `all` = 不排除本进程（对照实验）。
    let exclude_self = std::env::args().nth(2).as_deref() != Some("all");
    let h = match cap.start(CaptureOpts {
        exclude_self,
        apps: Vec::new(),
        trim_output_mic_channels: false,
    }) {
        Ok(h) => h,
        Err(e) => {
            println!("start failed: {e:?}");
            return;
        }
    };
    let (mut n, mut peak, mut nonzero) = (0u64, 0f32, 0u64);
    let mut fmt = (0u32, 0u16);
    let mut t_last = Instant::now();
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        while let Ok(f) = frames.try_recv() {
            n += 1;
            fmt = (f.sample_rate, f.channels);
            let p = f.samples.iter().fold(0f32, |m, s| m.max(s.abs()));
            if p > 1e-6 {
                nonzero += 1;
            }
            peak = peak.max(p);
        }
        if t_last.elapsed() >= Duration::from_secs(1) {
            t_last = Instant::now();
            println!(
                "  t+{}s frames={n} rate/ch={fmt:?}",
                secs - end.saturating_duration_since(Instant::now()).as_secs()
            );
        }
        while let Ok(e) = events.try_recv() {
            println!("event: {e:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    println!(
        "frames={n} nonzero_frames={nonzero} peak={peak:.4} rate/ch={fmt:?} last_error={:?}",
        cap.last_error()
    );
    let _ = cap.stop(h);
}

#[cfg(not(target_os = "macos"))]
fn main() {}
