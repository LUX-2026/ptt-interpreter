//! 豆包 AST 2.0 线协议回归（票 15a）。
//!
//! **夹具自证，非协议实测**：本文件没有任何真实抓包（当前没有豆包 Key）。请求帧由
//! `DoubaoWire` 按**字节跳动官方 `protos.tar.gz`（`ast_service.proto` / `rpcmeta.proto` /
//! `au_base.proto` / `events.proto`）** 编出；测试用**本文件手写的极简 protobuf 读取器**
//! 反解，刻意不复用 `prost`，避免「同一实现编码再解码」的自证循环。回包帧同理用手写
//! 编码器按官方字段号拼出，再喂给 `DoubaoWire::decode`。
//!
//! 拿到 Key 之后，本文件应被真实录制帧替换/补充；在那之前它只证明「编解码与官方字段表一致」。

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::type_complexity
)]

use std::collections::BTreeMap;

use ptt_link::doubao::{
    self, DoubaoConfig, DoubaoMode, DoubaoWire, OK_STATUS, RESOURCE_ID, TTS_RESOURCE_V1,
    TTS_RESOURCE_V2, VOICE_FEMALE, VOICE_MALE,
};
use ptt_link::error::LinkErrorKind;
use ptt_link::glossary::{Glossary, GlossaryEntry};
use ptt_link::protocol::ServerEvent;
use ptt_link::session::{Wire, WireFrame};

// ---------- 极简 protobuf 读取（仅覆盖本协议用到的 wire type） ----------

#[derive(Debug, Clone, PartialEq)]
enum Val {
    Varint(u64),
    Bytes(Vec<u8>),
    F32(f32),
    F64(f64),
}

fn varint(bytes: &[u8], at: &mut usize) -> u64 {
    let mut out = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = bytes[*at];
        *at += 1;
        out |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        assert!(shift < 64, "varint 过长");
    }
    out
}

fn fields(message: &[u8]) -> Vec<(u32, Val)> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < message.len() {
        let key = varint(message, &mut at);
        let tag = (key >> 3) as u32;
        let wire = key & 0x7;
        match wire {
            0 => out.push((tag, Val::Varint(varint(message, &mut at)))),
            1 => {
                let end = at + 8;
                out.push((
                    tag,
                    Val::F64(f64::from_le_bytes(message[at..end].try_into().unwrap())),
                ));
                at = end;
            }
            2 => {
                let len = usize::try_from(varint(message, &mut at)).unwrap();
                let end = at + len;
                out.push((tag, Val::Bytes(message[at..end].to_vec())));
                at = end;
            }
            5 => {
                let end = at + 4;
                out.push((
                    tag,
                    Val::F32(f32::from_le_bytes(message[at..end].try_into().unwrap())),
                ));
                at = end;
            }
            other => panic!("不支持的 wire type {other}"),
        }
    }
    out
}

fn one_varint(message: &[u8], tag: u32) -> Option<u64> {
    fields(message).into_iter().find_map(|(t, v)| {
        (t == tag).then_some(v).and_then(|v| match v {
            Val::Varint(n) => Some(n),
            _ => None,
        })
    })
}

fn one_bytes(message: &[u8], tag: u32) -> Option<Vec<u8>> {
    fields(message).into_iter().find_map(|(t, v)| {
        (t == tag).then_some(v).and_then(|v| match v {
            Val::Bytes(b) => Some(b),
            _ => None,
        })
    })
}

fn one_str(message: &[u8], tag: u32) -> Option<String> {
    one_bytes(message, tag).map(|b| String::from_utf8(b).unwrap())
}

fn all_str(message: &[u8], tag: u32) -> Vec<String> {
    fields(message)
        .into_iter()
        .filter_map(|(t, v)| match v {
            Val::Bytes(b) if t == tag => Some(String::from_utf8(b).unwrap()),
            _ => None,
        })
        .collect()
}

/// `message` 字段 10 是 `map<string,string>`：每个 entry 是 {1:key,2:value}。
fn map_field(message: &[u8], tag: u32) -> BTreeMap<String, String> {
    fields(message)
        .into_iter()
        .filter_map(|(t, v)| match v {
            Val::Bytes(b) if t == tag => {
                let key = one_str(&b, 1).unwrap_or_default();
                let value = one_str(&b, 2).unwrap_or_default();
                Some((key, value))
            }
            _ => None,
        })
        .collect()
}

// ---------- 极简 protobuf 写入（回包夹具，独立于 prost） ----------

fn put_varint(out: &mut Vec<u8>, mut n: u64) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn put_key(out: &mut Vec<u8>, tag: u32, wire: u64) {
    put_varint(out, (u64::from(tag) << 3) | wire);
}

fn put_varint_field(out: &mut Vec<u8>, tag: u32, n: i64) {
    put_key(out, tag, 0);
    put_varint(out, u64::from_ne_bytes(n.to_ne_bytes()));
}

fn put_bytes_field(out: &mut Vec<u8>, tag: u32, bytes: &[u8]) {
    put_key(out, tag, 2);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn put_str_field(out: &mut Vec<u8>, tag: u32, text: &str) {
    put_bytes_field(out, tag, text.as_bytes());
}

fn response(event: i32, text: &str, start: i32, end: i32, extra: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put_varint_field(&mut out, 2, i64::from(event));
    put_str_field(&mut out, 4, text);
    put_varint_field(&mut out, 5, i64::from(start));
    put_varint_field(&mut out, 6, i64::from(end));
    out.extend_from_slice(extra);
    out
}

/// `responseMeta` 夹具：会话 ID（tag 1）与状态码（tag 3），都按需给。
fn meta_bytes(session: Option<&str>, status: Option<i64>) -> Vec<u8> {
    let mut meta = Vec::new();
    if let Some(session) = session {
        put_str_field(&mut meta, 1, session);
    }
    if let Some(status) = status {
        put_varint_field(&mut meta, 3, status);
    }
    meta
}

fn response_with_meta(event: i32, text: &str, meta: &[u8]) -> Vec<u8> {
    let mut bytes = response(event, text, 0, 0, &[]);
    if !meta.is_empty() {
        put_bytes_field(&mut bytes, 1, meta);
    }
    bytes
}

fn cfg(mode: DoubaoMode) -> DoubaoConfig {
    let mut c = DoubaoConfig::new("test-api-key", "zh", "en");
    c.mode = mode;
    c.voice = VOICE_FEMALE.to_owned();
    c
}

fn decode_one(frame: WireFrame) -> Vec<ServerEvent> {
    DoubaoWire::new(cfg(DoubaoMode::S2s))
        .decode(frame)
        .expect("回包应能解码")
}

// ---------- 上行帧 ----------

#[test]
fn start_frame_matches_official_field_table_for_s2s() {
    let mut c = cfg(DoubaoMode::S2s);
    c.glossary = Glossary {
        entries: vec![GlossaryEntry {
            written: "理赔".into(),
            translation: "claim".into(),
            misheard: vec!["理培".into()],
        }],
        background: None,
    };
    let wire = DoubaoWire::new(c);
    let WireFrame::Binary(bytes) = wire.setup_frame() else {
        panic!("豆包必须是二进制帧");
    };

    assert_eq!(one_varint(&bytes, 2), Some(100), "StartSession=100");
    let meta = one_bytes(&bytes, 1).expect("request_meta");
    assert_eq!(
        one_str(&meta, 1).as_deref(),
        Some(RESOURCE_ID),
        "Endpoint（rpcmeta.proto 标 Required）"
    );
    assert_eq!(
        one_str(&meta, 4).as_deref(),
        Some(RESOURCE_ID),
        "ResourceID（rpcmeta.proto 标 Required）"
    );
    assert!(
        !one_str(&meta, 5).unwrap_or_default().is_empty(),
        "ConnectionID（WebSocket 必填）"
    );
    assert_eq!(
        one_str(&meta, 6).as_deref(),
        Some(wire.session_id()),
        "SessionID 必填且与连接一致"
    );
    assert!(
        one_varint(&meta, 7).is_none(),
        "首帧 Sequence=0；proto3 零值不上线，服务端缺省即 0"
    );

    let source = one_bytes(&bytes, 4).expect("source_audio");
    assert_eq!(one_str(&source, 4).as_deref(), Some("wav"));
    assert_eq!(one_str(&source, 5).as_deref(), Some("raw"));
    assert_eq!(one_varint(&source, 7), Some(16_000));
    assert_eq!(one_varint(&source, 8), Some(16));
    assert_eq!(one_varint(&source, 9), Some(1));

    let target = one_bytes(&bytes, 5).expect("s2s 必须带 target_audio");
    assert_eq!(one_str(&target, 4).as_deref(), Some("pcm"));
    assert_eq!(
        one_varint(&target, 7),
        Some(16_000),
        "16000Hz 才是 16bit 整型（24000 是 32float）"
    );

    let request = one_bytes(&bytes, 6).expect("request");
    assert_eq!(one_str(&request, 1).as_deref(), Some("s2s"));
    assert_eq!(one_str(&request, 2).as_deref(), Some("zh"));
    assert_eq!(one_str(&request, 3).as_deref(), Some("en"));
    assert_eq!(one_str(&request, 4).as_deref(), Some(VOICE_FEMALE));
    assert_eq!(
        one_str(&request, 8).as_deref(),
        Some(TTS_RESOURCE_V2),
        "固定音色必须带 tts_resource_id（票 25）"
    );

    let corpus = one_bytes(&request, 100).expect("corpus");
    assert!(all_str(&corpus, 9).contains(&"理赔".to_owned()));
    assert!(all_str(&corpus, 9).contains(&"理培".to_owned()));
    let glossary = map_field(&corpus, 10);
    assert_eq!(glossary.get("理赔").map(String::as_str), Some("claim"));
}

#[test]
fn s2t_has_no_target_audio_and_never_sends_speaker_id() {
    let mut c = cfg(DoubaoMode::S2t);
    // s2t 下即使配置里残留音色也不得发送（协议中 speaker_id 只对 s2s 有意义）。
    c.voice = VOICE_MALE.to_owned();
    assert_eq!(c.validate(), Ok(()));
    assert!(!c.voice_clones_input(), "s2t 不涉音色");
    let WireFrame::Binary(bytes) = DoubaoWire::new(c).setup_frame() else {
        panic!("二进制帧");
    };
    assert!(one_bytes(&bytes, 5).is_none(), "s2t 不带 target_audio");
    let request = one_bytes(&bytes, 6).expect("request");
    assert_eq!(one_str(&request, 1).as_deref(), Some("s2t"));
    assert!(
        one_str(&request, 4).is_none(),
        "proto3 空串不上线：speaker_id 必须缺省"
    );
    assert!(
        one_str(&request, 8).is_none(),
        "s2t 不请求译音：tts_resource_id 必须缺省"
    );
}

#[test]
fn cloning_mode_sends_no_tts_resource_id_and_male_voice_maps_to_v1() {
    // 空音色 = 复刻说话人；带上 tts_resource_id 反而可能改变服务端语义。
    let mut clone = cfg(DoubaoMode::S2s);
    clone.voice.clear();
    let WireFrame::Binary(bytes) = DoubaoWire::new(clone).setup_frame() else {
        panic!("二进制帧");
    };
    let request = one_bytes(&bytes, 6).expect("request");
    assert!(one_str(&request, 4).is_none(), "复刻不带 speaker_id");
    assert!(one_str(&request, 8).is_none(), "复刻不带 tts_resource_id");

    let mut male = cfg(DoubaoMode::S2s);
    male.voice = VOICE_MALE.to_owned();
    let WireFrame::Binary(bytes) = DoubaoWire::new(male).setup_frame() else {
        panic!("二进制帧");
    };
    let request = one_bytes(&bytes, 6).expect("request");
    assert_eq!(one_str(&request, 8).as_deref(), Some(TTS_RESOURCE_V1));
}

#[test]
fn audio_frame_is_task_request_with_little_endian_pcm() {
    let wire = DoubaoWire::new(cfg(DoubaoMode::S2s));
    // 先用掉 StartSession 的序号，验证逐帧 +1。
    assert!(matches!(wire.setup_frame(), WireFrame::Binary(_)));
    let WireFrame::Binary(bytes) = wire.audio_frame(&[1, -2, 300]) else {
        panic!("二进制帧");
    };
    assert_eq!(one_varint(&bytes, 2), Some(200), "TaskRequest=200");
    let meta = one_bytes(&bytes, 1).expect("每帧都带 request_meta");
    assert_eq!(
        one_str(&meta, 6).as_deref(),
        Some(wire.session_id()),
        "session_id"
    );
    assert!(
        !one_str(&meta, 5).unwrap_or_default().is_empty(),
        "connection_id"
    );
    assert_eq!(one_varint(&meta, 7), Some(1), "Start 之后 Sequence=1");
    let audio = one_bytes(&bytes, 4).expect("source_audio");
    assert_eq!(
        one_bytes(&audio, 14).as_deref(),
        Some(&[1, 0, 0xfe, 0xff, 0x2c, 0x01][..]),
        "16bit little-endian"
    );
}

#[test]
fn finish_frame_is_finish_session() {
    let wire = DoubaoWire::new(cfg(DoubaoMode::S2s));
    assert!(matches!(wire.setup_frame(), WireFrame::Binary(_)));
    assert!(matches!(
        wire.audio_frame(&[0_i16; 8]),
        WireFrame::Binary(_)
    ));
    let WireFrame::Binary(bytes) = wire.end_frame() else {
        panic!("二进制帧");
    };
    assert_eq!(one_varint(&bytes, 2), Some(102), "FinishSession=102");
    assert!(one_bytes(&bytes, 4).is_none());
    let meta = one_bytes(&bytes, 1).expect("request_meta");
    assert_eq!(
        one_varint(&meta, 7),
        Some(2),
        "Finish 也占一个序号（Start=0、音频=1、Finish=2）"
    );
}

#[test]
fn every_connection_gets_a_fresh_session_and_connection_id() {
    let c = cfg(DoubaoMode::S2s);
    let a = DoubaoWire::new(c.clone());
    let b = DoubaoWire::new(c);
    assert_ne!(a.session_id(), b.session_id());
    assert_ne!(a.connection_id(), b.connection_id());
}

// ---------- 回包帧 ----------

#[test]
fn session_started_opens_the_handshake_gate() {
    let wire = DoubaoWire::new(cfg(DoubaoMode::S2s));
    let bytes = response(150, "", 0, 0, &[]);
    let events = wire.decode(WireFrame::Binary(bytes)).unwrap();
    assert_eq!(events, vec![ServerEvent::SetupComplete]);
    assert!(wire.is_ready(&events[0]));
}

#[test]
fn source_and_translation_subtitles_decode_with_timing_and_person() {
    let mut extra = Vec::new();
    put_str_field(&mut extra, 9, "spk-7");
    put_varint_field(&mut extra, 7, 1); // spk_chg
    let start = decode_one(WireFrame::Binary(response(650, "", 100, 100, &extra)));
    assert_eq!(
        start,
        vec![ServerEvent::SourceStart {
            start_ms: 100,
            speaker_id: Some("spk-7".into()),
            speaker_changed: true,
        }]
    );

    let resp = decode_one(WireFrame::Binary(response(651, "你好", 100, 400, &[])));
    assert_eq!(resp, vec![ServerEvent::InputTranscription("你好".into())]);

    let end = decode_one(WireFrame::Binary(response(
        652,
        "你好，世界。",
        100,
        900,
        &[],
    )));
    assert_eq!(
        end,
        vec![ServerEvent::SourceEnd {
            text: "你好，世界。".into(),
            start_ms: 100,
            end_ms: 900,
            detected_language: None,
        }]
    );

    let tstart = decode_one(WireFrame::Binary(response(653, "", 100, 100, &[])));
    assert_eq!(
        tstart,
        vec![ServerEvent::TranslationStart {
            start_ms: 100,
            speaker_id: None,
            speaker_changed: false,
        }]
    );

    let tresp = decode_one(WireFrame::Binary(response(654, "Hello", 100, 500, &[])));
    assert_eq!(
        tresp,
        vec![ServerEvent::OutputTranscription("Hello".into())]
    );

    let tend = decode_one(WireFrame::Binary(response(
        655,
        "Hello, world.",
        100,
        900,
        &[],
    )));
    assert_eq!(
        tend,
        vec![ServerEvent::TranslationEnd {
            text: "Hello, world.".into(),
            start_ms: 100,
            end_ms: 900,
        }]
    );
}

#[test]
fn detected_language_is_kept_only_when_present() {
    let mut extra = Vec::new();
    put_str_field(&mut extra, 10, "zh");
    let events = decode_one(WireFrame::Binary(response(652, "你好。", 0, 500, &extra)));
    assert_eq!(
        events,
        vec![ServerEvent::SourceEnd {
            text: "你好。".into(),
            start_ms: 0,
            end_ms: 500,
            detected_language: Some("zh".into()),
        }]
    );
}

#[test]
fn tts_response_is_16bit_pcm_and_empty_audio_is_dropped() {
    let mut extra = Vec::new();
    put_bytes_field(&mut extra, 3, &[0x10, 0x00, 0xf0, 0xff]);
    let events = decode_one(WireFrame::Binary(response(352, "", 0, 0, &extra)));
    assert_eq!(
        events,
        vec![ServerEvent::Audio {
            samples: vec![16, -16],
            sample_rate: 16_000,
        }]
    );
    assert!(decode_one(WireFrame::Binary(response(352, "", 0, 0, &[]))).is_empty());
}

#[test]
fn session_and_connection_failures_become_session_failed_without_server_text() {
    // 服务端 message 可能回显请求内容 → 只保留状态码。
    let mut extra = Vec::new();
    put_str_field(&mut extra, 4, "echo of test-api-key");
    let mut bytes = response(153, "", 0, 0, &[]);
    let mut meta = Vec::new();
    put_varint_field(&mut meta, 3, 45_000_001);
    put_bytes_field(&mut bytes, 1, &meta);
    let events = decode_one(WireFrame::Binary(bytes));
    assert_eq!(
        events,
        vec![ServerEvent::SessionFailed {
            status_code: 45_000_001
        }]
    );
    assert!(!format!("{events:?}").contains("test-api-key"));

    let events = decode_one(WireFrame::Binary(response(51, "", 0, 0, &extra)));
    assert_eq!(events, vec![ServerEvent::SessionFailed { status_code: 0 }]);
    assert!(!format!("{events:?}").contains("test-api-key"));
}

#[test]
fn failure_codes_follow_the_status_semantics_not_event_numbers() {
    use doubao::{classify_session_failure, is_ok};
    assert!(is_ok(0) && is_ok(OK_STATUS));
    let kinds = [
        (40_000_000, LinkErrorKind::Auth), // 4xxxxxxx 客户端错
        (45_000_001, LinkErrorKind::Auth), // 请求参数无效
        (45_000_002, LinkErrorKind::Auth), // 空音频
        (45_000_081, LinkErrorKind::Auth), // 等包超时
        (45_000_151, LinkErrorKind::Auth), // 音频格式不正确
        (49_999_999, LinkErrorKind::Auth),
        (50_000_000, LinkErrorKind::Drop), // 5xxxxxxx 服务端错
        (55_000_031, LinkErrorKind::Rate), // 服务器繁忙
        (55_000_999, LinkErrorKind::Drop), // 服务内部其他错误
        (51, LinkErrorKind::Drop),         // 51 是事件号，不是状态码
    ];
    for (code, kind) in kinds {
        assert_eq!(classify_session_failure(code).kind(), kind, "code={code}");
    }
    // 鉴权/配置类不重试；豆包整体不走重连阶梯（运行时另有关闭断言）。
    assert!(!classify_session_failure(45_000_001).retryable());
}

#[test]
fn non_ok_status_on_any_frame_becomes_a_failure_frame() {
    // 正常事件号 + 非 OK 状态码：不再把文本当内容，而是失败（票 25 / 对拍第 4 行）。
    let bytes = response_with_meta(651, "不应上屏", &meta_bytes(None, Some(45_000_001)));
    let events = decode_one(WireFrame::Binary(bytes));
    assert_eq!(
        events,
        vec![ServerEvent::SessionFailed {
            status_code: 45_000_001
        }]
    );
    // 20_000_000 是成功，正常出内容。
    let bytes = response_with_meta(651, "你好", &meta_bytes(None, Some(i64::from(OK_STATUS))));
    assert_eq!(
        decode_one(WireFrame::Binary(bytes)),
        vec![ServerEvent::InputTranscription("你好".into())]
    );
}

#[test]
fn frames_from_another_session_are_dropped() {
    let wire = DoubaoWire::new(cfg(DoubaoMode::S2s));
    let foreign = response_with_meta(651, "别人的话", &meta_bytes(Some("other-session"), None));
    assert!(wire.decode(WireFrame::Binary(foreign)).unwrap().is_empty());

    let mine = response_with_meta(651, "我的话", &meta_bytes(Some(wire.session_id()), None));
    assert_eq!(
        wire.decode(WireFrame::Binary(mine)).unwrap(),
        vec![ServerEvent::InputTranscription("我的话".into())]
    );

    // 服务端没给 SessionID（缺省）时不据此丢弃，避免把合法帧误杀。
    let no_meta = response(651, "无元数据", 0, 0, &[]);
    assert_eq!(
        wire.decode(WireFrame::Binary(no_meta)).unwrap(),
        vec![ServerEvent::InputTranscription("无元数据".into())]
    );
}

#[test]
fn session_finished_finalizes_the_pending_sentence_boundary() {
    assert_eq!(
        decode_one(WireFrame::Binary(response(152, "", 0, 0, &[]))),
        vec![ServerEvent::SessionFinished]
    );
    assert_eq!(
        decode_one(WireFrame::Binary(response(250, "", 0, 0, &[]))),
        vec![ServerEvent::AudioMuted]
    );
}

#[test]
fn usage_response_carries_billed_duration() {
    let mut meta = Vec::new();
    let mut billing = Vec::new();
    put_varint_field(&mut billing, 2, 12_345);
    put_bytes_field(&mut meta, 5, &billing);
    let mut bytes = response(154, "", 0, 0, &[]);
    put_bytes_field(&mut bytes, 1, &meta);
    assert_eq!(
        decode_one(WireFrame::Binary(bytes)),
        vec![ServerEvent::Usage {
            audio_ms: Some(12_345),
            in_tokens: None,
            out_tokens: None,
        }]
    );
}

#[test]
fn unknown_event_decodes_to_nothing_and_text_frames_are_rejected() {
    assert!(decode_one(WireFrame::Binary(response(999, "x", 0, 0, &[]))).is_empty());
    let wire = DoubaoWire::new(cfg(DoubaoMode::S2s));
    assert!(wire.decode(WireFrame::Text("{}".into())).is_err());
    assert!(wire
        .decode(WireFrame::Binary(vec![0xff, 0xff, 0xff]))
        .is_err());
}

#[test]
fn debug_never_prints_credentials_or_content() {
    let mut c = cfg(DoubaoMode::S2s);
    c.glossary.entries.push(GlossaryEntry {
        written: "机密".into(),
        translation: "secret".into(),
        misheard: vec![],
    });
    let text = format!("{c:?}");
    assert!(!text.contains("test-api-key"));
    assert!(!text.contains("机密") && !text.contains("secret"));
    let events = decode_one(WireFrame::Binary(response(651, "机密内容", 0, 0, &[])));
    assert!(!format!("{events:?}").contains("机密内容"));
}
