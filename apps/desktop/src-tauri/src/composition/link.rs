//! 方案端口（`ptt_core::interpreter`）的本地腿装配（ADR-0020 B0）。
//!
//! 只做「旁听 `ListenSink` / 发言 `Notice` → 统一事件」的转发，**不改变任何用户可见行为**：
//! 既有 IPC 事件仍由原通道发出，端口只是同源的第二条订阅线。云端腿（卡 04）接入后，
//! 上层消费者再改为只读端口。

use std::sync::Arc;

use ptt_core::interpreter::{
    Direction, Interpreter, InterpreterEvent, LinkPhase, LocalInterpreter, PatchField,
    PatchStatus as PortPatchStatus, Scheme, SubtitleDraftEvent, SubtitleFinalEvent,
    SubtitlePatchEvent, SubtitleStage, Text,
};

use crate::listen::ports::{
    BacklogEvent, DraftStage, LangHintEvent, ListenHealthEvent, ListenSink,
    PatchField as SinkPatch, PatchStatus as SinkPatchStatus, SubtitleDraft, SubtitleFinal,
    SubtitlePatch, UnreadEvent,
};

/// 两个方向的本地腿解释器；由 `composition::root::compose` 创建并注入。
pub struct LinkRuntime {
    pub listen: Arc<LocalInterpreter>,
    pub speak: Arc<LocalInterpreter>,
}

impl LinkRuntime {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            listen: LocalInterpreter::new(Direction::Listen),
            speak: LocalInterpreter::new(Direction::Speak),
        })
    }
}

/// 首次有字幕事件时把本地腿标成 `live`（B0 粗粒度；精确相位由卡 05 接既有状态机）。
fn mark_live(interp: &LocalInterpreter) {
    if interp.link_state().phase != LinkPhase::Live {
        interp.set_phase(LinkPhase::Live, None);
    }
}

/// 旁听出口装饰器：先把事件映射进端口，再原样交给既有 `AppSink`。
pub struct LocalListenSink {
    inner: Arc<dyn ListenSink>,
    interpreter: Arc<LocalInterpreter>,
}

impl LocalListenSink {
    pub fn new(inner: Arc<dyn ListenSink>, interpreter: Arc<LocalInterpreter>) -> Self {
        Self { inner, interpreter }
    }

    fn draft_event(e: &SubtitleDraft) -> InterpreterEvent {
        InterpreterEvent::SubtitleDraft(SubtitleDraftEvent {
            direction: Direction::Listen,
            utt_id: e.utt_id,
            scheme: Scheme::Local,
            speaker: e.speaker.clone(),
            speaker_uncertain: e.speaker_uncertain,
            raw: e.raw.as_ref().map(|s| Text::new(s.0.clone())),
            translated: e.translated.as_ref().map(|s| Text::new(s.0.clone())),
            stage: match e.stage {
                DraftStage::Draft => SubtitleStage::Draft,
                DraftStage::Stable => SubtitleStage::Stable,
                DraftStage::Cancel => SubtitleStage::Cancel,
            },
            // 与 `ipc_events::draft_event` 同口径：listen 的 stable 即追加块。
            append: e.stage == DraftStage::Stable,
            origin: None,
            stable_len: None,
            heard: None,
            person: None,
        })
    }

    fn final_event(e: &SubtitleFinal) -> InterpreterEvent {
        InterpreterEvent::SubtitleFinal(SubtitleFinalEvent {
            direction: Direction::Listen,
            utt_id: e.utt_id,
            scheme: Scheme::Local,
            speaker: e.speaker.clone(),
            speaker_uncertain: e.speaker_uncertain,
            raw: Text::new(e.raw.0.clone()),
            translated: e.translated.as_ref().map(|s| Text::new(s.0.clone())),
            same_lang: e.same_lang,
            engine: e.engine.clone(),
            ended_ago_ms: e.ended_ago_ms,
            interrupted: e.interrupted,
            origin: None,
            stable_len: None,
            heard: None,
            person: None,
        })
    }

    fn patch_event(e: &SubtitlePatch) -> Option<InterpreterEvent> {
        let field = match e.field {
            SinkPatch::Raw => PatchField::Raw,
            SinkPatch::Translated => PatchField::Translated,
            // 说话人晚到（AC-03）只补本地字幕行，不属于同传协议字段，不发布到端口。
            SinkPatch::Speaker => return None,
        };
        Some(InterpreterEvent::SubtitlePatch(SubtitlePatchEvent {
            direction: Direction::Listen,
            utt_id: e.utt_id,
            scheme: Scheme::Local,
            field,
            text: Text::new(e.text.0.clone()),
            // 原样映射既有 `subtitle_patch.status`：逃生口失败终态到端口仍是 failed（空文本），
            // 不会被读成「翻译成功但文本为空」。
            status: Some(match e.status {
                SinkPatchStatus::Done => PortPatchStatus::Done,
                SinkPatchStatus::Failed => PortPatchStatus::Failed,
            }),
            origin: None,
        }))
    }
}

impl ListenSink for LocalListenSink {
    fn subtitle_draft(&self, e: SubtitleDraft) {
        mark_live(&self.interpreter);
        self.interpreter.publish(Self::draft_event(&e));
        self.inner.subtitle_draft(e);
    }

    fn subtitle_final(&self, e: SubtitleFinal) {
        mark_live(&self.interpreter);
        self.interpreter.publish(Self::final_event(&e));
        self.inner.subtitle_final(e);
    }

    fn subtitle_patch(&self, e: SubtitlePatch) {
        if let Some(ev) = Self::patch_event(&e) {
            self.interpreter.publish(ev);
        }
        self.inner.subtitle_patch(e);
    }

    fn backlog_level(&self, e: BacklogEvent) {
        self.inner.backlog_level(e);
    }

    fn lang_hint(&self, e: LangHintEvent) {
        self.inner.lang_hint(e);
    }

    fn listen_health(&self, e: ListenHealthEvent) {
        self.inner.listen_health(e);
    }

    fn room_leg(&self, snap: Option<crate::quick::RoomLegSnap>) {
        self.inner.room_leg(snap);
    }

    fn listen_status(&self, snap: Option<crate::quick::ListenStatusSnap>) {
        self.inner.listen_status(snap);
    }

    fn subtitle_unread(&self, e: UnreadEvent) {
        self.inner.subtitle_unread(e);
    }

    fn save_paused(&self, paused: bool) {
        self.inner.save_paused(paused);
    }

    fn tts_skipped(&self, utt_id: u64, reason: &'static str) {
        self.inner.tts_skipped(utt_id, reason);
    }

    fn playback_backlog(&self, depth: usize, rate: f32, skipped_utt_ids: Vec<u64>) {
        self.inner.playback_backlog(depth, rate, skipped_utt_ids);
    }

    fn diar_degraded(&self, reason: &'static str) {
        self.inner.diar_degraded(reason);
    }

    fn aec_degraded(&self) {
        self.inner.aec_degraded();
    }

    fn tap_caps(&self, caps: ptt_platform::TapCaps) {
        self.inner.tap_caps(caps);
    }

    fn asr_backlog(&self, depth: u32) {
        self.inner.asr_backlog(depth);
    }
}

/// 发言草稿（`Notice::SpeakSrc`）：原文先出。
pub fn publish_speak_src(interp: &LocalInterpreter, utt_id: u64, src: &str) {
    mark_live(interp);
    interp.publish(InterpreterEvent::SubtitleDraft(speak_draft(
        utt_id,
        Some(Text::new(src)),
        None,
        SubtitleStage::Draft,
    )));
}

/// 发言草稿增量（`Notice::SpeakDelta`）：`reset` = 先清空再追加。
pub fn publish_speak_delta(interp: &LocalInterpreter, utt_id: u64, text: &str, reset: bool) {
    mark_live(interp);
    interp.publish(InterpreterEvent::SubtitleDraft(speak_draft(
        utt_id,
        None,
        Some(Text::new(if reset { "" } else { text })),
        SubtitleStage::Stable,
    )));
}

/// 发言定稿（`Notice::SpeakFinal`）：`dst=None` = 译文缺失。
pub fn publish_speak_final(
    interp: &LocalInterpreter,
    utt_id: u64,
    src: &str,
    dst: Option<&str>,
    engine: Option<&str>,
) {
    mark_live(interp);
    interp.publish(InterpreterEvent::SubtitleFinal(SubtitleFinalEvent {
        direction: Direction::Speak,
        utt_id,
        scheme: Scheme::Local,
        speaker: String::new(),
        speaker_uncertain: false,
        raw: Text::new(src),
        translated: dst.map(Text::new),
        same_lang: false,
        engine: engine.map(str::to_owned),
        ended_ago_ms: 0,
        interrupted: false,
        origin: None,
        stable_len: None,
        heard: None,
        person: None,
    }));
}

fn speak_draft(
    utt_id: u64,
    raw: Option<Text>,
    translated: Option<Text>,
    stage: SubtitleStage,
) -> SubtitleDraftEvent {
    let append = stage == SubtitleStage::Stable
        && translated.as_ref().is_some_and(|t| !t.as_str().is_empty());
    SubtitleDraftEvent {
        direction: Direction::Speak,
        utt_id,
        scheme: Scheme::Local,
        speaker: String::new(),
        speaker_uncertain: false,
        raw,
        translated,
        stage,
        append,
        origin: None,
        stable_len: None,
        heard: None,
        person: None,
    }
}

/// 把方案级链路状态映射成落库标注（票 17）：只记事实。
/// `scheme=cloud` 且供应商未知时 `provider=None`（上游异常/未装配），不臆造供应商。
pub fn source_tag_of(ls: &ptt_core::interpreter::LinkState) -> ptt_store::SourceTag {
    match ls.scheme {
        Scheme::Local => ptt_store::SourceTag::local(),
        Scheme::Cloud => ptt_store::SourceTag {
            scheme: ptt_store::UtteranceScheme::Cloud,
            provider: ls.provider.map(|p| p.as_str().to_string()),
            mode: ls.mode.map(|m| m.as_str().to_string()),
        },
    }
}

/// `SchemeSource` 端口：每次落库时读当前方案。云端腿接管时读云腿实时快照（`provider/mode` 一并带出），
/// 否则读本地腿；未选择云端 = 恒本地（旧行为）。读的是**腿槽**：热切换换腿后落库标注自动跟随。
pub struct LinkSchemeSource {
    local: Arc<LocalInterpreter>,
    cloud: Arc<super::cloud::CloudLegSlot>,
}

impl LinkSchemeSource {
    pub fn new(local: Arc<LocalInterpreter>, cloud: Arc<super::cloud::CloudLegSlot>) -> Self {
        Self { local, cloud }
    }
}

impl crate::listen::ports::SchemeSource for LinkSchemeSource {
    fn current(&self) -> ptt_store::SourceTag {
        let ls = self.cloud.link_state();
        if ls.scheme == Scheme::Cloud {
            return source_tag_of(&ls);
        }
        source_tag_of(&self.local.link_state())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use super::*;
    use crate::listen::ports::SinkSlot;

    /// 只数 `aec_degraded`；其余事件不需要（空实现足够）。
    #[derive(Default)]
    struct CountAec(AtomicUsize);

    impl ListenSink for CountAec {
        fn subtitle_draft(&self, _: SubtitleDraft) {}
        fn subtitle_final(&self, _: SubtitleFinal) {}
        fn subtitle_patch(&self, _: SubtitlePatch) {}
        fn backlog_level(&self, _: BacklogEvent) {}
        fn lang_hint(&self, _: LangHintEvent) {}
        fn listen_health(&self, _: ListenHealthEvent) {}
        fn aec_degraded(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// 装配回归（AC-02）：生产链是 `SinkSlot → LocalListenSink → AppSink`，两层装饰器都必须转出
    /// `aec_degraded`；漏一层就被 trait 默认空实现静默吞掉，VPIO 起不来时用户看不到任何提示。
    #[test]
    fn aec_degraded_reaches_the_inner_sink_through_the_real_wrappers() {
        let count = Arc::new(CountAec::default());
        let slot = SinkSlot::default();
        slot.bind(Arc::new(LocalListenSink::new(
            Arc::clone(&count) as Arc<dyn ListenSink>,
            LocalInterpreter::new(Direction::Listen),
        )));
        slot.aec_degraded();
        assert_eq!(
            count.0.load(Ordering::SeqCst),
            1,
            "aec_degraded 必须穿过 SinkSlot 与 LocalListenSink"
        );
    }

    #[derive(Default)]
    struct Recorder {
        backlogs: Mutex<Vec<u32>>,
    }

    impl ListenSink for Recorder {
        fn subtitle_draft(&self, _: SubtitleDraft) {}
        fn subtitle_final(&self, _: SubtitleFinal) {}
        fn subtitle_patch(&self, _: SubtitlePatch) {}
        fn backlog_level(&self, _: BacklogEvent) {}
        fn lang_hint(&self, _: LangHintEvent) {}
        fn listen_health(&self, _: ListenHealthEvent) {}
        fn asr_backlog(&self, depth: u32) {
            self.backlogs.lock().unwrap().push(depth);
        }
    }

    /// CodeRabbit Minor：`composition::root` 绑定的生产装饰器必须转发 `asr_backlog`；
    /// 否则 `AppSink` 侧永远收不到（测试用的 `Both` sink 有转发，会把这一层漏掉）。
    #[test]
    fn local_sink_forwards_asr_backlog_to_the_inner_sink() {
        let inner = Arc::new(Recorder::default());
        let sink = LocalListenSink::new(
            Arc::clone(&inner) as Arc<dyn ListenSink>,
            LocalInterpreter::new(Direction::Listen),
        );
        sink.asr_backlog(3);
        assert_eq!(*inner.backlogs.lock().unwrap(), vec![3]);
    }

    /// 只记 #153 的 `listen_status` 与 N-1293 的 `room_leg`；其余事件不需要（空实现足够）。
    #[derive(Default)]
    struct StatusRecorder {
        statuses: Mutex<Vec<Option<crate::quick::ListenStatusSnap>>>,
        room_legs: Mutex<Vec<Option<crate::quick::RoomLegSnap>>>,
    }

    impl ListenSink for StatusRecorder {
        fn subtitle_draft(&self, _: SubtitleDraft) {}
        fn subtitle_final(&self, _: SubtitleFinal) {}
        fn subtitle_patch(&self, _: SubtitlePatch) {}
        fn backlog_level(&self, _: BacklogEvent) {}
        fn lang_hint(&self, _: LangHintEvent) {}
        fn listen_health(&self, _: ListenHealthEvent) {}
        fn listen_status(&self, snap: Option<crate::quick::ListenStatusSnap>) {
            self.statuses.lock().unwrap().push(snap);
        }
        fn room_leg(&self, snap: Option<crate::quick::RoomLegSnap>) {
            self.room_legs.lock().unwrap().push(snap);
        }
    }

    /// #153 装配回归：生产链是 `SinkSlot → LocalListenSink → AppSink`，两层装饰器都必须转出
    /// `listen_status` 与 `room_leg`；漏一层就被 trait 默认空实现静默吞掉，
    /// `tray_state.permission/source/stream` 恒为 null，权限缺失时用户看不到「去授权」。
    #[test]
    fn listen_status_and_room_leg_reach_the_inner_sink_through_the_real_wrappers() {
        let inner = Arc::new(StatusRecorder::default());
        let slot = SinkSlot::default();
        slot.bind(Arc::new(LocalListenSink::new(
            Arc::clone(&inner) as Arc<dyn ListenSink>,
            LocalInterpreter::new(Direction::Listen),
        )));
        let snap = crate::quick::ListenStatusSnap {
            permission: crate::quick::PermissionSnap {
                system_audio: crate::quick::SystemAudioPermission::NotDetermined,
            },
            source: crate::quick::ListenSourceActual::None,
            stream: crate::quick::StreamSnap {
                last_frame_at: None,
                frames_1s: 0,
                nonzero_rms_1s: 0.0,
                silent_ms: None,
                silent_frames_after_ms: 60_000,
            },
        };
        slot.listen_status(Some(snap.clone()));
        slot.room_leg(Some(crate::quick::RoomLegSnap::active()));

        assert_eq!(
            *inner.statuses.lock().unwrap(),
            vec![Some(snap)],
            "listen_status 必须穿过 SinkSlot 与 LocalListenSink"
        );
        assert_eq!(
            *inner.room_legs.lock().unwrap(),
            vec![Some(crate::quick::RoomLegSnap::active())],
            "room_leg 必须穿过 SinkSlot 与 LocalListenSink"
        );
    }

    /// #123：逃生口失败终态（`status=failed`、空文本）必须以 `status=failed` 到达端口；
    /// 正常回填带 `done`。否则端口消费者会把空文本 done 读成「翻译成功但文本为空」，
    /// 且失败行永远停在待补。
    #[test]
    fn patch_status_reaches_the_port() {
        let interp = LocalInterpreter::new(Direction::Listen);
        let rx = interp.subscribe();
        let gross = Arc::new(CountAec::default());
        let sink = LocalListenSink::new(
            Arc::clone(&gross) as Arc<dyn ListenSink>,
            Arc::clone(&interp),
        );

        sink.subtitle_patch(SubtitlePatch {
            utt_id: 9,
            field: SinkPatch::Translated,
            text: crate::listen::ports::Secret(String::new()),
            speaker_uncertain: None,
            status: SinkPatchStatus::Failed,
            ext: Default::default(),
        });
        sink.subtitle_patch(SubtitlePatch {
            utt_id: 9,
            field: SinkPatch::Translated,
            text: crate::listen::ports::Secret("译".into()),
            speaker_uncertain: None,
            status: SinkPatchStatus::Done,
            ext: Default::default(),
        });

        let mut patches = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let InterpreterEvent::SubtitlePatch(p) = ev {
                patches.push(p);
            }
        }
        assert_eq!(patches.len(), 2, "两条 patch 都必须到端口");
        assert_eq!(patches[0].status, Some(PortPatchStatus::Failed));
        assert_eq!(patches[0].text.as_str(), "", "失败终态不写正文");
        assert_eq!(patches[1].status, Some(PortPatchStatus::Done));
        assert_eq!(patches[1].text.as_str(), "译");
    }
}
