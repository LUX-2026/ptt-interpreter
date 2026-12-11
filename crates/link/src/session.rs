//! 会话驱动：建连后**必须**等 `setupComplete` 再送音频（研究记录 §7 第一坑）。
//!
//! 传输被抽象为 [`Transport`]（线帧级别），协议编解码抽象为 [`Wire`]：
//! - Gemini = JSON 文本帧（[`crate::protocol::GeminiWire`]）；
//! - 豆包 AST 2.0 = protobuf 二进制帧（[`crate::doubao::DoubaoWire`]）。
//!
//! 这样两条供应商只在 `Wire` 上不同，握手门、事件泵、重连/轮换编排完全共用；
//! 测试用录制帧回放替换网络，真实编解码路径仍全部走到。

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;

use crate::error::{DropReason, LinkFailure};
use crate::protocol::{GeminiWire, ProtocolError, ServerEvent, HANDSHAKE_TIMEOUT_MS};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 一条 WebSocket 线帧（文本或二进制）。
#[derive(Clone, PartialEq, Eq)]
pub enum WireFrame {
    Text(String),
    Binary(Vec<u8>),
}

impl WireFrame {
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Binary(_) => None,
        }
    }

    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Text(_) => None,
            Self::Binary(bytes) => Some(bytes),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Text(text) => text.chars().count(),
            Self::Binary(bytes) => bytes.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// 红线 2：线帧可能含音频样本或转写文本，Debug 只给字节/字符数。
impl std::fmt::Debug for WireFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text(text) => write!(f, "Text(<{} chars>)", text.chars().count()),
            Self::Binary(bytes) => write!(f, "Binary(<{} bytes>)", bytes.len()),
        }
    }
}

/// 供应商线协议：把统一动作编成线帧，把入站线帧解成统一事件。
pub trait Wire: Send {
    /// 会话开始帧（Gemini `setup` / 豆包 `StartSession`）。
    fn setup_frame(&self) -> WireFrame;
    /// 一块 16kHz mono PCM。
    fn audio_frame(&self, pcm: &[i16]) -> WireFrame;
    /// 推流结束帧（Gemini `audioStreamEnd` / 豆包 `FinishSession`）。
    fn end_frame(&self) -> WireFrame;
    /// 解一条入站帧；未知事件返回空（向前兼容）。
    fn decode(&self, frame: WireFrame) -> Result<Vec<ServerEvent>, ProtocolError>;
    /// 该事件是否携带**协议失败**（有明确失败分类）。握手期间收到时立即返回，
    /// 不再等到 15s 握手超时。默认 `None`（Gemini 不产出 `SessionFailed`，行为不变）。
    fn failure(&self, _event: &ServerEvent) -> Option<LinkFailure> {
        None
    }
    /// 该事件是否表示「握手完成、可以送音频」。
    fn is_ready(&self, event: &ServerEvent) -> bool;
}

/// 一条 WebSocket 传输。`recv_frame` 返回 `None` = 对端正常关闭。
pub trait Transport: Send {
    fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>>;
    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>>;

    /// 该传输是否支持主动心跳（生产 WebSocket = true；脚本回放默认 false）。
    fn supports_heartbeat(&self) -> bool {
        false
    }

    /// **任意入站帧**（文本 / 二进制 / Ping / Pong / Close）的累计计数。
    /// 心跳存活判据是「没有任何入站帧」，不是「没有音频」——静音会议不能误判断线。
    fn inbound_seq(&self) -> u64 {
        0
    }

    /// 发一个 WebSocket Ping。默认空实现（脚本回放不需要）。
    fn send_ping(&mut self) -> BoxFuture<'_, Result<(), LinkFailure>> {
        Box::pin(async { Ok(()) })
    }
}

/// 发送前置条件不满足（还没收到 `setupComplete`）。调用方必须当作**编程错误**处理：
/// 正确路径是等 `ready()` 为真再送音频。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotReady;

/// 会话状态机（不含网络实现）。
pub struct Session<T: Transport> {
    transport: T,
    wire: Box<dyn Wire>,
    /// setup 只发一次：`handshake` 可被节拍反复轮询（`now_or_never`），不得重复下发。
    setup_sent: bool,
    ready: bool,
    pending: VecDeque<ServerEvent>,
    /// 握手绝对截止时刻：只记一次，不随 `handshake` 被反复轮询而刷新。
    deadline: Option<tokio::time::Instant>,
}

impl<T: Transport> Session<T> {
    /// Gemini 兼容构造：传已算好的 `setup` JSON 文本（既有调用点保持不变）。
    pub fn new(transport: T, setup: String) -> Self {
        Self::with_wire(transport, Box::new(GeminiWire::from_setup(setup)))
    }

    pub fn with_wire(transport: T, wire: Box<dyn Wire>) -> Self {
        Self {
            transport,
            wire,
            setup_sent: false,
            ready: false,
            pending: VecDeque::new(),
            deadline: None,
        }
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    /// 传输是否支持主动心跳（见 [`Transport::supports_heartbeat`]）。
    pub fn supports_heartbeat(&self) -> bool {
        self.transport.supports_heartbeat()
    }

    /// 任意入站帧的累计计数（见 [`Transport::inbound_seq`]）。
    pub fn inbound_seq(&self) -> u64 {
        self.transport.inbound_seq()
    }

    /// 发一个 WebSocket Ping（由运行时心跳驱动）。
    pub async fn send_ping(&mut self) -> Result<(), LinkFailure> {
        self.transport.send_ping().await
    }

    /// 发送 setup 并**等到 `setupComplete`**。期间到达的其他事件缓存给 [`Self::next`]。
    ///
    /// 可被反复轮询（每次 `now_or_never` 一次）：setup 已发出时不会重发，
    /// 仍在等 `setupComplete`。调用方负责判断是否继续轮询。
    pub async fn handshake(&mut self) -> Result<(), LinkFailure> {
        if self.ready {
            return Ok(());
        }
        if !self.setup_sent {
            self.transport.send_frame(self.wire.setup_frame()).await?;
            self.setup_sent = true;
        }
        let deadline = *self.deadline.get_or_insert_with(|| {
            tokio::time::Instant::now() + tokio::time::Duration::from_millis(HANDSHAKE_TIMEOUT_MS)
        });
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(LinkFailure::Drop(DropReason::Timeout));
            }
            let msg = tokio::time::timeout(remaining, self.transport.recv_frame())
                .await
                .map_err(|_| LinkFailure::Drop(DropReason::Timeout))??;
            let Some(frame) = msg else {
                return Err(LinkFailure::Drop(DropReason::Closed));
            };
            let events = self
                .wire
                .decode(frame)
                .map_err(|_| LinkFailure::Drop(DropReason::Closed))?;
            for e in events {
                if self.wire.is_ready(&e) {
                    self.ready = true;
                    return Ok(());
                }
                // 票 25：握手期就到达的失败帧按它自己的状态码分类，不落成 15s 超时。
                if let Some(failure) = self.wire.failure(&e) {
                    return Err(failure);
                }
                self.pending.push_back(e);
            }
        }
    }

    /// 送一块 16kHz mono PCM。**未 ready 时拒绝**（`setupComplete` 门）。
    pub async fn send_audio(&mut self, pcm: &[i16]) -> Result<(), NotReady> {
        if !self.ready {
            return Err(NotReady);
        }
        self.transport
            .send_frame(self.wire.audio_frame(pcm))
            .await
            .map_err(|_| NotReady)
    }

    /// 推流结束标记；之后保留 15–20s 接收窗（由调用方计 [`crate::protocol::TAIL_RECEIVE_MS`]）。
    pub async fn send_audio_end(&mut self) -> Result<(), NotReady> {
        if !self.ready {
            return Err(NotReady);
        }
        self.transport
            .send_frame(self.wire.end_frame())
            .await
            .map_err(|_| NotReady)
    }

    /// 读下一批服务端事件（一次消息可含多条）。`None` = 对端关闭。
    ///
    /// **不得在此加空闲超时**：会议静音超过任何短阈值都很常见，把「暂时没有转写」判成
    /// `E_LINK_DROP` 会触发无谓重连。超时只属于握手（[`Self::handshake`]）；连接是否已死
    /// 由运行时 [`crate::runtime::CloudRuntime`] 的主动心跳判定——周期性发 Ping，
    /// 以 [`Transport::inbound_seq`]（任意入站帧，含 Pong）是否增长为准，而不是以是否收到音频/转写为准。
    pub async fn next(&mut self) -> Result<Option<Vec<ServerEvent>>, LinkFailure> {
        loop {
            if let Some(first) = self.pending.pop_front() {
                return Ok(Some(vec![first]));
            }
            let msg = self.transport.recv_frame().await?;
            match msg {
                None => return Ok(None),
                Some(frame) => {
                    let events = self
                        .wire
                        .decode(frame)
                        .map_err(|_| LinkFailure::Drop(DropReason::Closed))?;
                    // 未知事件：继续读，直到拿到已知事件或关闭（向前兼容）。
                    if !events.is_empty() {
                        return Ok(Some(events));
                    }
                }
            }
        }
    }
}

/// 让 `Box<dyn Transport>`（运行时装配用）也能直接当 `Transport` 使用。
impl Transport for Box<dyn Transport> {
    fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
        (**self).send_frame(frame)
    }

    fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
        (**self).recv_frame()
    }

    fn supports_heartbeat(&self) -> bool {
        (**self).supports_heartbeat()
    }

    fn inbound_seq(&self) -> u64 {
        (**self).inbound_seq()
    }

    fn send_ping(&mut self) -> BoxFuture<'_, Result<(), LinkFailure>> {
        (**self).send_ping()
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// 录制帧回放：入站脚本 + 出站记录。
    pub struct FakeTransport {
        inbound: VecDeque<Option<WireFrame>>,
        pub outbound: Vec<WireFrame>,
    }

    impl FakeTransport {
        /// 文本帧脚本（Gemini 夹具与既有测试用）。
        pub fn new(lines: impl IntoIterator<Item = String>) -> Self {
            Self::new_frames(lines.into_iter().map(WireFrame::Text))
        }

        pub fn new_frames(frames: impl IntoIterator<Item = WireFrame>) -> Self {
            Self {
                inbound: frames.into_iter().map(Some).collect(),
                outbound: Vec::new(),
            }
        }

        /// 出站文本帧（Gemini 断言用；二进制帧不参与）。
        pub fn outbound_text(&self) -> Vec<String> {
            self.outbound
                .iter()
                .filter_map(|f| f.as_text().map(str::to_owned))
                .collect()
        }
    }

    impl Transport for FakeTransport {
        fn send_frame(&mut self, frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
            self.outbound.push(frame);
            Box::pin(async { Ok(()) })
        }

        fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
            let next = self.inbound.pop_front().unwrap_or(None);
            Box::pin(async move { Ok(next) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::FakeTransport;
    use super::*;
    use crate::assembler::{Assembler, Final, Update};
    use crate::protocol::{LiveConfig, ServerEvent};

    fn lines(raw: &str) -> Vec<String> {
        raw.lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn normal() -> &'static str {
        include_str!("../tests/fixtures/normal.jsonl")
    }
    fn interrupted() -> &'static str {
        include_str!("../tests/fixtures/interrupted.jsonl")
    }
    fn server_end() -> &'static str {
        include_str!("../tests/fixtures/server_end.jsonl")
    }

    #[tokio::test(start_paused = true)]
    async fn sixty_seconds_of_silence_is_not_an_error() {
        // 会议里静音超 20s 很常见：接收循环不得因此判 E_LINK_DROP。
        let cfg = LiveConfig::translate("p1", "en");
        let setup = crate::protocol::setup_message(&cfg).unwrap();
        let setup_line = r#"{"setupComplete":{}}"#.to_owned();
        let turn_line = r#"{"serverContent":{"turnComplete":true}}"#.to_owned();
        struct SetupThenSilence {
            setup_done: bool,
            setup_line: String,
            turn_line: String,
        }
        impl Transport for SetupThenSilence {
            fn send_frame(&mut self, _frame: WireFrame) -> BoxFuture<'_, Result<(), LinkFailure>> {
                Box::pin(async { Ok(()) })
            }
            fn recv_frame(&mut self) -> BoxFuture<'_, Result<Option<WireFrame>, LinkFailure>> {
                let (line, wait) = if self.setup_done {
                    (self.turn_line.clone(), true)
                } else {
                    self.setup_done = true;
                    (self.setup_line.clone(), false)
                };
                Box::pin(async move {
                    if wait {
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    }
                    Ok(Some(WireFrame::Text(line)))
                })
            }
        }
        let t = SetupThenSilence {
            setup_done: false,
            setup_line,
            turn_line,
        };
        let mut s = Session::new(t, setup);
        s.handshake().await.unwrap();
        let events = s.next().await.expect("静音 60s 不得报错").unwrap();
        assert!(matches!(events.first(), Some(ServerEvent::TurnComplete)));
    }

    async fn run_fixture(fixture: &str) -> (Vec<Update>, Vec<String>) {
        let cfg = LiveConfig::translate("p1", "en");
        let setup = crate::protocol::setup_message(&cfg).unwrap();
        let mut session = Session::new(FakeTransport::new(lines(fixture)), setup);
        session.handshake().await.unwrap();
        assert!(session.ready());
        let mut assembler = Assembler::with_identity();
        let mut updates = Vec::new();
        while let Some(events) = session.next().await.unwrap() {
            for e in events {
                updates.extend(assembler.on_event(&e, 0));
            }
        }
        (updates, session.transport.outbound_text())
    }

    #[tokio::test]
    async fn tail_transcription_after_stream_end_is_finalized_not_truncated() {
        // 票面「最后一句不被截半」：推流结束后到达的尾句仍要完整收下并定稿。
        let cfg = LiveConfig::translate("p1", "en");
        let setup = crate::protocol::setup_message(&cfg).unwrap();
        let script = vec![
            r#"{"setupComplete":{}}"#.to_owned(),
            r#"{"serverContent":{"inputTranscription":{"text":"最后一句"}}}"#.to_owned(),
            r#"{"serverContent":{"outputTranscription":{"text":"the last sentence."}}}"#.to_owned(),
        ];
        let mut s = Session::new(FakeTransport::new(script), setup);
        s.handshake().await.unwrap();
        s.send_audio_end().await.unwrap();
        let mut assembler = Assembler::with_identity();
        let mut finals = Vec::new();
        while let Some(events) = s.next().await.unwrap() {
            for e in events {
                finals.extend(assembler.on_event(&e, 0));
            }
        }
        let texts: Vec<String> = finals
            .iter()
            .filter_map(|u| match u {
                Update::Final(f) => Some(f.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.contains(&"最后一句".to_owned()),
            "尾句原文被截断：{texts:?}"
        );
        assert!(
            texts.contains(&"the last sentence.".to_owned()),
            "尾句译文被截断：{texts:?}"
        );
    }

    #[tokio::test]
    async fn handshake_waits_for_setup_complete_and_sends_setup_first() {
        let cfg = LiveConfig::translate("p1", "en");
        let setup = crate::protocol::setup_message(&cfg).unwrap();
        let t = FakeTransport::new(lines(normal()));
        let mut s = Session::new(t, setup.clone());
        s.handshake().await.unwrap();
        assert!(s.ready());
        assert_eq!(s.transport.outbound[0], WireFrame::Text(setup));
    }

    #[tokio::test]
    async fn sending_audio_before_setup_complete_is_rejected() {
        let cfg = LiveConfig::translate("p1", "en");
        let setup = crate::protocol::setup_message(&cfg).unwrap();
        let mut s = Session::new(FakeTransport::new(lines(normal())), setup);
        // 破坏性自检：若去掉 ready 门，这里会 Ok（测试变红）。
        assert_eq!(s.send_audio(&[1, 2, 3]).await, Err(NotReady));
        assert_eq!(s.send_audio_end().await, Err(NotReady));
        // 出站只有 0 条（连 setup 都没发）。
        assert!(s.transport.outbound.is_empty());
    }

    #[tokio::test]
    async fn setup_done_then_audio_send_uses_realtime_input_shape() {
        let cfg = LiveConfig::translate("p1", "en");
        let setup = crate::protocol::setup_message(&cfg).unwrap();
        let mut s = Session::new(FakeTransport::new(lines(normal())), setup);
        s.handshake().await.unwrap();
        s.send_audio(&[10, -10]).await.unwrap();
        let audio = s.transport.outbound_text().pop().unwrap();
        assert!(audio.contains("\"realtimeInput\""));
        assert!(audio.contains("audio/pcm;rate=16000"));
    }

    #[tokio::test]
    async fn normal_fixture_produces_draft_final_per_turn_with_stable_origin() {
        let (updates, _) = run_fixture(normal()).await;
        // 第 0 回合：原文两片 + 译文一片 → 草稿×3，定稿×2（原文、译文各一）。
        // 第 1 回合：一句话 → 草稿×1，定稿×2。
        let finals: Vec<&Update> = updates
            .iter()
            .filter(|u| matches!(u, Update::Final(_)))
            .collect();
        assert_eq!(finals.len(), 4);
        let mut origins = Vec::new();
        for f in finals {
            if let Update::Final(x) = f {
                origins.push(x.origin);
            }
        }
        assert_eq!(
            origins,
            vec![0, 0, 1, 1],
            "同一回合两路共享 origin，跨回合 +1"
        );
        let drafts: Vec<&Update> = updates
            .iter()
            .filter(|u| matches!(u, Update::Draft(_)))
            .collect();
        // 第 0 回合：原文两片 + 译文一片 → 草稿×3；第 1 回合：原文/译文各一片 → 草稿×2。
        // 定稿每回合两路各一。
        assert_eq!(drafts.len(), 5);
        // 每个 origin 的 stable_len 单调不减。
        let mut last: Vec<u32> = vec![0, 0];
        for u in &updates {
            if let Update::Draft(d) = u {
                let idx = usize::try_from(d.origin).unwrap();
                assert!(d.stable_len >= last[idx]);
                last[idx] = d.stable_len;
            }
        }
    }

    #[tokio::test]
    async fn interrupted_fixture_wraps_up_in_flight_turn_with_marker_then_rejoins() {
        let (updates, _) = run_fixture(interrupted()).await;
        // 卡 20：打断不再整句取消——在途两路照常定稿并标 interrupted。
        assert!(
            !updates.iter().any(|u| matches!(u, Update::Cancel(_))),
            "打断不得再按取消处理"
        );
        let finals: Vec<&Final> = updates
            .iter()
            .filter_map(|u| match u {
                Update::Final(f) => Some(f),
                _ => None,
            })
            .collect();
        assert_eq!(
            finals.iter().filter(|f| f.interrupted).count(),
            2,
            "在途两路都要带打断标记收尾"
        );
        // 恢复窗口内服务端继续推同一句 → 接回原 origin，回合结束再定稿两路（非打断）。
        assert!(
            finals.iter().any(|f| !f.interrupted),
            "后续完整回合仍定稿两路"
        );
        assert!(
            finals.iter().all(|f| f.origin == 0),
            "恢复窗口内接回原行，不推进 origin"
        );
    }

    #[tokio::test]
    async fn server_end_fixture_closes_cleanly_without_panicking() {
        let cfg = LiveConfig::translate("p1", "en");
        let setup = crate::protocol::setup_message(&cfg).unwrap();
        let mut s = Session::new(FakeTransport::new(lines(server_end())), setup);
        s.handshake().await.unwrap();
        let mut saw_goaway = false;
        while let Some(events) = s.next().await.unwrap() {
            for e in events {
                if matches!(e, ServerEvent::GoAway { .. }) {
                    saw_goaway = true;
                }
            }
        }
        assert!(saw_goaway, "服务端主动结束前应给 goAway");
    }

    #[tokio::test]
    async fn live_mode_setup_shares_the_same_fixture_path() {
        let mut cfg = LiveConfig::translate("p1", "en");
        cfg.mode = crate::protocol::GeminiMode::Live;
        cfg.model = "gemini-live-test".into();
        cfg.glossary.entries.push(crate::glossary::GlossaryEntry {
            written: "理赔".into(),
            translation: "claim".into(),
            misheard: vec![],
        });
        let setup = crate::protocol::setup_message(&cfg).unwrap();
        assert!(setup.contains("systemInstruction"));
        assert!(!setup.contains("translationConfig"));
        let mut s = Session::new(FakeTransport::new(lines(normal())), setup);
        s.handshake().await.unwrap();
        let events = s.next().await.unwrap().unwrap();
        assert!(matches!(
            events.first(),
            Some(ServerEvent::InputTranscription(_)) | Some(ServerEvent::OutputTranscription(_))
        ));
    }
}
