//! 工单 #18 外环验收：声道校验 ≥2、写入前两路；BlackHole 16ch 可作目标（spec §11 验收 19 的道具侧）。

use ptt_platform::OutFormat;
use ptt_platform_macos::{check_output_format, StreamFmt, VmicWriter};

fn fmt(channels: u32) -> StreamFmt {
    StreamFmt {
        sample_rate: 48_000.0,
        is_linear_pcm: true,
        is_float: true,
        bits_per_channel: 32,
        interleaved: true,
        channels,
    }
}

#[test]
fn v18_18_channel_validation_accepts_two_or_more_including_sixteen() {
    assert_eq!(
        check_output_format(&fmt(2)),
        Ok(OutFormat {
            sample_rate: 48_000,
            channels: 2
        })
    );
    assert_eq!(
        check_output_format(&fmt(16)),
        Ok(OutFormat {
            sample_rate: 48_000,
            channels: 16
        }),
        "BlackHole 16ch 可作目标"
    );
    assert!(check_output_format(&fmt(1)).is_err(), "单声道不足 2 路");
    assert!(check_output_format(&fmt(0)).is_err());
    assert!(check_output_format(&StreamFmt {
        interleaved: false,
        ..fmt(2)
    })
    .is_err());
    assert!(check_output_format(&StreamFmt {
        is_float: false,
        ..fmt(2)
    })
    .is_err());
}

#[test]
fn v18_18_writer_feeds_first_two_channels_and_zeroes_the_rest() {
    let w = VmicWriter::with_capacity(48_000, 16, 48_000 * 2);
    assert_eq!(w.push_pcm24k(&[16_384; 4_800]), 0);
    assert_eq!(w.flush(), 0);
    let mut out = vec![9.0f32; 16 * 200];
    w.render(&mut out);
    let mut any = false;
    for frame in out.chunks(16) {
        if frame[0] != 0.0 || frame[1] != 0.0 {
            any = true;
        }
        assert_eq!(frame[0], frame[1], "前两路同值");
        assert!(
            frame[2..].iter().all(|&v| v == 0.0),
            "第 3 路起必须静音：{frame:?}"
        );
    }
    assert!(any, "至少应写入一些信号");
}
