//! 真机探针：主线程泵 run loop，工作线程调用系统朗读合成，打印音色数与合成结果（不出声）。
//! 运行：`cargo run -p ptt-platform-macos --example speech_probe`（需要 macOS；见 README.md「已知限制」）。

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn main() {
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};
    use ptt_platform::SystemSpeech;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let s = ptt_platform_macos::native_system_speech();
        let voices = s.list_voices().map(|v| v.len());
        let t0 = Instant::now();
        let r = s.synthesize("Hello from the interpreter box.", None, "en-US", 1.0);
        let _ = tx.send((
            voices,
            r.map(|c| (c.samples.len(), c.sample_rate)),
            t0.elapsed(),
        ));
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Ok(res) = rx.try_recv() {
            println!("voices/result/elapsed = {res:?}");
            return;
        }
        let until = NSDate::dateWithTimeIntervalSinceNow(0.05);
        NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &until);
    }
    println!("TIMEOUT: 60s 内没有结果");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
