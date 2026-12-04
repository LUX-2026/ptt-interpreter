//! diar 测试：提取器 mock、门面与降级。

use super::*;

// ---------- 提取器 mock ----------

#[test]
fn diar_mock_extractor_script_tag_and_fallback() {
    let mut m = MockExtractor::new(2)
        .with_tag(3, vec![0.0, 1.0])
        .with_fallback(vec![1.0, 0.0]);
    m.push(vec![5.0, 5.0]).push_err(ExtractError::TooShort);
    let mut out = [0.0; 2];
    m.extract_into(&[3.0], &mut out).unwrap();
    assert_eq!(out, [5.0, 5.0]); // 脚本优先
    assert_eq!(
        m.extract_into(&[3.0], &mut out),
        Err(ExtractError::TooShort)
    );
    m.extract_into(&[3.2], &mut out).unwrap();
    assert_eq!(out, [0.0, 1.0]); // 标签
    m.extract_into(&[9.0], &mut out).unwrap();
    assert_eq!(out, [1.0, 0.0]); // 兜底
    assert_eq!(m.calls(), 4);
    let mut empty = MockExtractor::new(2);
    assert!(empty.extract_into(&[], &mut out).is_err());
    assert_eq!(cosine_distance(&[0.0, 0.0], &[1.0, 0.0]), None);
    assert_eq!(cosine_distance(&[1.0], &[1.0, 0.0]), None);
}

// ---------- 门面与降级 ----------

fn tagged_mock(dim: usize, n: usize) -> MockExtractor {
    let mut m = MockExtractor::new(dim);
    for i in 0..n {
        m = m.with_tag(i as i64, basis(dim, i));
    }
    m
}

fn pcm(tag: i64, secs: f32) -> Vec<f32> {
    vec![tag as f32; (secs * SAMPLE_RATE as f32) as usize]
}

#[test]
fn diar_diarizer_full_mode_me_not_clustered() {
    let mock = tagged_mock(8, 3);
    let mut d = Diarizer::new(DiarConfig::default(), Some(Box::new(mock))).unwrap();
    assert_eq!(d.mode(), DiarMode::Full);
    let k0 = d.process_peer(1, &pcm(0, 3.0)).key.unwrap();
    let k1 = d.process_peer(2, &pcm(1, 3.0)).key.unwrap();
    let k0b = d.process_peer(3, &pcm(0, 2.0)).key.unwrap();
    assert_ne!(k0, k1);
    assert_eq!(k0, k0b);
    let me = d.process_mine(4);
    assert_eq!(me.assignment.speaker, Speaker::Me);
    assert_eq!(me.key, Some(SpeakerBook::ME));
    assert_eq!(d.clusterer().len(), 2, "“我”不得进入聚类");
    assert_eq!(d.book().effective(4), Some(SpeakerBook::ME));
    assert!(d.labels_enabled());
}

#[test]
fn diar_diarizer_low_off_and_missing_extractor_degrade() {
    let low = DiarConfig::for_level(DiarLevel::Low);
    let mut d = Diarizer::new(low, Some(Box::new(tagged_mock(8, 2)))).unwrap();
    assert_eq!(d.mode(), DiarMode::MeVsPeer);
    assert_eq!(d.degrade_reason(), Some(DegradeReason::LevelLow));
    let o = d.process_peer(1, &pcm(0, 3.0));
    assert_eq!(o.assignment.speaker, Speaker::Peer(0));
    assert_eq!(o.assignment.kind, AssignKind::PeerOnly);
    assert_eq!(
        d.process_peer(2, &pcm(1, 3.0)).assignment.speaker,
        Speaker::Peer(0)
    );

    let mut off = Diarizer::new(DiarConfig::for_level(DiarLevel::Off), None).unwrap();
    assert!(!off.labels_enabled());
    let o = off.process_peer(1, &pcm(0, 3.0));
    assert_eq!((o.key, o.assignment.kind), (None, AssignKind::Disabled));

    let mut none = Diarizer::new(DiarConfig::default(), None).unwrap();
    assert_eq!(
        none.degrade_reason(),
        Some(DegradeReason::ExtractorUnavailable)
    );
    assert_eq!(
        none.process_peer(1, &pcm(0, 3.0)).assignment.speaker,
        Speaker::Peer(0)
    );
    assert_eq!(none.process_mine(2).assignment.speaker, Speaker::Me);
}

#[test]
fn diar_diarizer_extract_failures_degrade_without_error() {
    // 脚本为空、无兜底：每次都失败。
    let mut d =
        Diarizer::new(DiarConfig::default(), Some(Box::new(MockExtractor::new(8)))).unwrap();
    let o1 = d.process_peer(1, &pcm(0, 3.0));
    let o2 = d.process_peer(2, &pcm(0, 3.0));
    assert_eq!(o1.assignment.kind, AssignKind::ExtractFailed);
    assert_eq!(o1.assignment.speaker, Speaker::Unknown);
    assert!(o1.assignment.uncertain && o1.degraded.is_none() && o2.degraded.is_none());
    let o3 = d.process_peer(3, &pcm(0, 3.0));
    assert_eq!(o3.degraded, Some(DegradeReason::ExtractFailures));
    assert_eq!(d.mode(), DiarMode::MeVsPeer);
    let o4 = d.process_peer(4, &pcm(0, 3.0));
    assert_eq!(
        (o4.assignment.speaker, o4.degraded),
        (Speaker::Peer(0), None)
    );
}

#[test]
fn diar_diarizer_extractor_too_short_is_not_a_failure() {
    // 回归：提取器说“太短”只是这段不可用，连续出现不得把整个档位降级为“我/对方”。
    let mut m = MockExtractor::new(8);
    for _ in 0..10 {
        m.push_err(ExtractError::TooShort);
    }
    let mut d = Diarizer::new(DiarConfig::default(), Some(Box::new(m))).unwrap();
    for u in 1..=10 {
        let o = d.process_peer(u, &pcm(0, 3.0));
        assert_eq!(o.assignment.kind, AssignKind::Carried);
        assert!(o.assignment.uncertain && o.degraded.is_none());
    }
    assert_eq!(d.mode(), DiarMode::Full);
}

#[test]
fn diar_diarizer_reset_degrade_recovers_full_mode() {
    let mut m = MockExtractor::new(8);
    for _ in 0..3 {
        m.push_err(ExtractError::Failed("x"));
    }
    let m = m.with_fallback(basis(8, 0));
    let mut d = Diarizer::new(DiarConfig::default(), Some(Box::new(m))).unwrap();
    for u in 1..=3 {
        d.process_peer(u, &pcm(0, 3.0));
    }
    assert_eq!(d.mode(), DiarMode::MeVsPeer);
    assert_eq!(d.degrade_reason(), Some(DegradeReason::ExtractFailures));
    assert!(d.reset_degrade());
    assert_eq!((d.mode(), d.degrade_reason()), (DiarMode::Full, None));
    let o = d.process_peer(4, &pcm(0, 3.0));
    assert_eq!(o.assignment.kind, AssignKind::Created);
    // 恢复后失败计数已清零：再失败一次不会立刻降级。
    assert!(!d.reset_degrade(), "没有处于降级中时返回 false");

    // 档位本身是 low / 没有提取器：不能“恢复”。
    let mut low = Diarizer::new(
        DiarConfig::for_level(DiarLevel::Low),
        Some(Box::new(MockExtractor::new(8))),
    )
    .unwrap();
    assert!(!low.reset_degrade() && low.mode() == DiarMode::MeVsPeer);
    let mut none = Diarizer::new(DiarConfig::default(), None).unwrap();
    assert!(!none.reset_degrade());
}

#[test]
fn diar_diarizer_success_resets_failure_count_and_bad_embedding_counts_as_failure() {
    let mut m = MockExtractor::new(8);
    let nan = vec![f32::NAN; 8];
    m.push_err(ExtractError::Failed("x"))
        .push(nan.clone())
        .push(basis(8, 0));
    m.push(nan.clone())
        .push_err(ExtractError::TooShort)
        .push(basis(8, 1));
    let mut d = Diarizer::new(DiarConfig::default(), Some(Box::new(m))).unwrap();
    for u in 1..=6 {
        d.process_peer(u, &pcm(0, 3.0));
    }
    assert_eq!(d.mode(), DiarMode::Full, "成功一次应清零连续失败计数");
    assert_eq!(d.clusterer().len(), 2);
}

#[test]
fn diar_diarizer_short_and_empty_segments_skip_extractor() {
    let mock = tagged_mock(8, 2);
    let mut d = Diarizer::new(DiarConfig::default(), Some(Box::new(mock))).unwrap();
    let first = d.process_peer(1, &pcm(0, 0.5));
    assert_eq!(
        (first.assignment.kind, first.assignment.speaker),
        (AssignKind::Carried, Speaker::Unknown)
    );
    d.process_peer(2, &pcm(0, 3.0));
    let short = d.process_peer(3, &pcm(1, 0.5));
    assert_eq!(short.assignment.speaker, Speaker::Peer(0));
    assert!(short.assignment.uncertain);
    let empty = d.process_peer(4, &[]);
    assert_eq!(empty.assignment.kind, AssignKind::Skipped);
    assert_eq!(d.clusterer().len(), 1);
}

#[test]
fn diar_diarizer_dim_mismatch_with_config_is_rejected() {
    let cfg = DiarConfig {
        dim: Some(16),
        ..DiarConfig::default()
    };
    assert!(matches!(
        Diarizer::new(cfg, Some(Box::new(MockExtractor::new(8)))),
        Err(DiarError::DimMismatch {
            expected: 16,
            got: 8
        })
    ));
    assert!(Diarizer::new(DiarConfig::default(), Some(Box::new(MockExtractor::new(0)))).is_err());
}

#[test]
fn diar_diarizer_merge_syncs_clusterer_and_undo_redo_restores() {
    let mock = tagged_mock(8, 2);
    let mut d = Diarizer::new(DiarConfig::default(), Some(Box::new(mock))).unwrap();
    let ka = d.process_peer(1, &pcm(0, 3.0)).key.unwrap();
    let kb = d.process_peer(2, &pcm(1, 3.0)).key.unwrap();
    d.apply(Action::Merge { from: kb, into: ka }, 1).unwrap();
    assert_eq!(d.clusterer().len(), 1);
    // 合并后，B 的声音归到 A。
    let k = d.process_peer(3, &pcm(1, 3.0));
    assert!(k.assignment.distance.is_finite());
    d.apply(Action::Undo, 2).unwrap();
    assert_eq!(d.clusterer().len(), 2);
    assert_eq!(d.book().effective(2), Some(kb));
    d.apply(Action::Redo, 3).unwrap();
    assert_eq!(d.clusterer().len(), 1);
    assert_eq!(d.book().effective(2), Some(ka));
}

#[test]
fn diar_diarizer_auto_merge_and_name_backfill() {
    let cfg = DiarConfig {
        assign_distance: 0.1,
        update_distance: 0.05,
        merge_distance: 0.40, // 测试机制：默认 0.30 与构造距离 0.3 贴边
        ..DiarConfig::default()
    };
    let (u, v) = (basis(8, 0), basis(8, 1));
    let mut m = MockExtractor::new(8);
    m.push(u.clone())
        .push(at_distance(&u, &v, 0.3))
        .push(basis(8, 5));
    let mut d = Diarizer::new(cfg, Some(Box::new(m))).unwrap();
    for i in 1..=3 {
        d.process_peer(i, &pcm(0, 3.0));
    }
    assert_eq!(d.clusterer().len(), 3);
    let merged = d.auto_merge(1);
    assert_eq!(merged.len(), 1);
    assert_eq!(d.clusterer().len(), 2);

    let profiles = vec![
        profile(1, "名甲", basis(8, 5)),
        profile(2, "名乙", basis(8, 6)),
    ];
    let r = d.backfill_names(&profiles, 2);
    assert_eq!(r.len(), 1);
    assert!(r[0].1.is_ok());
    let key = d.book().raw_speaker(3).unwrap().unwrap();
    assert_eq!(d.book().display_label(Some(key)), "名甲");
    // 已有显示名的簇不被覆盖。
    let r = d.backfill_names(&profiles, 3);
    assert_eq!(r[0].1, Err(BookError::Unchanged));
}

#[test]
fn diar_diarizer_auto_merge_does_not_redo_a_merge_the_user_undid() {
    let cfg = DiarConfig {
        assign_distance: 0.1,
        update_distance: 0.05,
        merge_distance: 0.40, // 测试机制：默认 0.30 与构造距离 0.3 贴边
        ..DiarConfig::default()
    };
    let (u, v) = (basis(8, 0), basis(8, 1));
    let mut m = MockExtractor::new(8);
    m.push(u.clone())
        .push(at_distance(&u, &v, 0.3))
        .push(basis(8, 5));
    let mut d = Diarizer::new(cfg, Some(Box::new(m))).unwrap();
    for i in 1..=3 {
        d.process_peer(i, &pcm(0, 3.0));
    }
    assert_eq!(d.auto_merge(1).len(), 1);
    d.apply(Action::Undo, 2).unwrap();
    assert_eq!(d.clusterer().len(), 3);
    assert!(d.auto_merge(3).is_empty(), "用户撤销过的合并不得被自动合回");
    assert_eq!(d.clusterer().len(), 3);
    // 用户自己重做这次合并后，记忆解除（之后再撤销又会被记住）。
    d.apply(Action::Redo, 4).unwrap();
    assert_eq!(d.clusterer().len(), 2);
}

fn oversplit_diarizer() -> (Diarizer, Vec<usize>) {
    let dim = 64;
    let cs = centers(3, dim, 5);
    let mut r = Lcg(2024);
    let mut m = MockExtractor::new(dim);
    let mut truth = Vec::new();
    for _ in 0..10 {
        for (t, c) in cs.iter().enumerate() {
            m.push(sample(&mut r, c, 0.05));
            truth.push(t);
        }
    }
    // 故意过严：同一个人被在线层拆成多个簇。
    let cfg = DiarConfig {
        assign_distance: 0.05,
        update_distance: 0.04,
        ..DiarConfig::default()
    };
    let mut d = Diarizer::new(cfg, Some(Box::new(m))).unwrap();
    for i in 0..truth.len() {
        d.process_peer(i as u64 + 1, &pcm(0, 3.0));
    }
    (d, truth)
}

fn distinct_effective(d: &Diarizer, n: usize) -> usize {
    let mut v: Vec<_> = (1..=n as u64)
        .filter_map(|u| d.book().effective(u))
        .collect();
    v.sort_unstable();
    v.dedup();
    v.len()
}

#[test]
fn diar_diarizer_offline_recluster_fixes_oversplit_and_undoes() {
    let (mut d, truth) = oversplit_diarizer();
    let n = truth.len();
    assert!(distinct_effective(&d, n) > 3, "前置：在线层应过度拆分");
    let e = d.recluster_offline(1).unwrap().unwrap();
    assert!(matches!(e, LogEntry::Recluster { .. }));
    assert_eq!(distinct_effective(&d, n), 3);
    for i in 0..n {
        for j in (i + 1)..n {
            let same = d.book().effective(i as u64 + 1) == d.book().effective(j as u64 + 1);
            assert_eq!(same, truth[i] == truth[j]);
        }
    }
    d.apply(Action::Undo, 2).unwrap();
    assert!(distinct_effective(&d, n) > 3);
    // 没有新内容时再回填一次不应出错。
    assert!(d.recluster_offline(3).is_ok());
}

#[test]
fn diar_diarizer_offline_recluster_does_not_override_user_edits() {
    let (mut d, _) = oversplit_diarizer();
    let target = d.book().effective(2).unwrap();
    let before = d.book().effective(1).unwrap();
    assert_ne!(before, target);
    d.apply(
        Action::Reassign {
            utt: 1,
            to: target,
            scope: Scope::One,
        },
        1,
    )
    .unwrap();
    d.recluster_offline(2).unwrap();
    assert_eq!(
        d.book().effective(1),
        Some(target),
        "用户手动改过的句子不得被回填覆盖"
    );
}

#[test]
fn diar_diarizer_recluster_noop_when_not_full_or_empty() {
    let mut d =
        Diarizer::new(DiarConfig::default(), Some(Box::new(MockExtractor::new(8)))).unwrap();
    assert_eq!(d.recluster_offline(1).unwrap(), None);
    let mut low = Diarizer::new(DiarConfig::for_level(DiarLevel::Low), None).unwrap();
    assert_eq!(low.recluster_offline(1).unwrap(), None);
    d.degrade(DegradeReason::ExtractFailures);
    assert_eq!(d.mode(), DiarMode::MeVsPeer);
}
