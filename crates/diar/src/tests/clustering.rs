//! diar 测试：在线聚类。

use super::*;

// ---------- 在线聚类 ----------

#[test]
fn diar_separates_two_speakers() {
    let (c, pairs) = run_online(2, 15, 11);
    assert_pure(&pairs, 2);
    assert_eq!(c.len(), 2);
}

#[test]
fn diar_separates_three_speakers() {
    let (c, pairs) = run_online(3, 15, 22);
    assert_pure(&pairs, 3);
    assert_eq!(c.len(), 3);
}

#[test]
fn diar_separates_four_speakers() {
    let (c, pairs) = run_online(4, 15, 33);
    assert_pure(&pairs, 4);
    assert_eq!(c.len(), 4);
}

#[test]
fn diar_new_speaker_needs_min_duration() {
    let u = basis(8, 0);
    let w = basis(8, 2);
    let mut c = IncrementalClusterer::new(DiarConfig::default()).unwrap();
    // 第一个就太短：无上一说话人 → Unknown，不建簇。
    let a = c.assign(&u, 0.5).unwrap();
    assert_eq!(a.speaker, Speaker::Unknown);
    assert_eq!(a.kind, AssignKind::Carried);
    assert!(a.uncertain);
    assert_eq!(c.len(), 0);
    // 默认 3.0s（T-0027 标定）起才能建簇；1.0s 不够。
    let a = c.assign(&u, 1.0).unwrap();
    assert_eq!(a.kind, AssignKind::Carried);
    assert_eq!(c.len(), 0);
    let a = c.assign(&u, 3.0).unwrap();
    assert_eq!(a.kind, AssignKind::Created);
    assert_eq!(a.confidence, 1.0);
    // 另一个人只说 0.5s：沿用上一说话人，不建簇。
    let a = c.assign(&w, 0.5).unwrap();
    assert_eq!(a.kind, AssignKind::Carried);
    assert_eq!(a.speaker, Speaker::Peer(0));
    assert_eq!(c.len(), 1);
    // 够长才新建。
    let a = c.assign(&w, 3.0).unwrap();
    assert_eq!(a.kind, AssignKind::Created);
    assert_eq!(a.speaker, Speaker::Peer(1));
    assert!(a.distance > 0.9);
}

#[test]
fn diar_centroid_drift_protection() {
    let u = basis(8, 0);
    let v = basis(8, 1);
    let mut c = IncrementalClusterer::new(DiarConfig::default()).unwrap();
    c.assign(&u, 3.0).unwrap();
    let before = c.cluster(0).unwrap().centroid().to_vec();

    // 灰区（0.40 ≤ d < 0.50）：归入但标不确定，质心不动。
    let a = c.assign(&at_distance(&u, &v, 0.45), 3.0).unwrap();
    assert_eq!(a.kind, AssignKind::Matched);
    assert!(a.uncertain);
    assert_eq!(c.cluster(0).unwrap().centroid(), &before[..]);

    // 很近但时长 < 2.0s：归入，质心不动。
    let a = c.assign(&at_distance(&u, &v, 0.2), 1.5).unwrap();
    assert_eq!(a.kind, AssignKind::Matched);
    assert!(!a.uncertain);
    assert_eq!(c.cluster(0).unwrap().centroid(), &before[..]);
    assert_eq!(c.cluster(0).unwrap().raw_len(), 1);

    // 很近且够长：才更新质心，且只挪一点（保留 90%）。
    let a = c.assign(&at_distance(&u, &v, 0.2), 3.0).unwrap();
    assert_eq!(a.kind, AssignKind::Updated);
    let after = c.cluster(0).unwrap().centroid().to_vec();
    assert_ne!(after, before);
    let moved = 1.0 - after.iter().zip(&before).map(|(x, y)| x * y).sum::<f32>();
    assert!(moved > 0.0 && moved < 0.05, "质心移动过大：{moved}");
    assert_eq!(c.cluster(0).unwrap().raw_len(), 2);
}

#[test]
fn diar_max_speakers_cap() {
    let cfg = DiarConfig {
        max_speakers: 3,
        ..DiarConfig::default()
    };
    let mut c = IncrementalClusterer::new(cfg).unwrap();
    let mut kinds = Vec::new();
    for i in 0..5 {
        kinds.push(c.assign(&basis(8, i), 3.0).unwrap());
    }
    assert_eq!(c.len(), 3);
    assert!(kinds[..3].iter().all(|a| a.kind == AssignKind::Created));
    assert!(kinds[3..]
        .iter()
        .all(|a| a.kind == AssignKind::CapForced && a.uncertain));
}

#[test]
fn diar_raw_ring_keeps_latest_50() {
    let mut r = Lcg(5);
    let center = rand_unit(&mut r, 64);
    let mut c = IncrementalClusterer::new(DiarConfig::default()).unwrap();
    for _ in 0..70 {
        c.assign(&sample(&mut r, &center, 0.03), 3.0).unwrap();
    }
    assert_eq!(c.len(), 1);
    assert_eq!(c.cluster(0).unwrap().raw_len(), 50);

    let mut ring = EmbedRing::new(2, 3);
    for i in 0..5u64 {
        ring.push(&[i as f32, 0.0], i);
    }
    let tags: Vec<u64> = ring.iter().map(|(_, t)| t).collect();
    assert_eq!(tags, vec![2, 3, 4]);
    assert_eq!(ring.capacity(), 3);
}

#[test]
fn diar_restore_keeps_post_merge_additions_and_last_speaker() {
    // 回归：撤销合并不得丢掉合并后新归入该簇的语音/质心更新，也要还原“上一说话人”。
    let (e0, e1) = (basis(8, 0), basis(8, 1));
    let mut c = IncrementalClusterer::new(DiarConfig::default()).unwrap();
    c.assign(&e0, 3.0).unwrap();
    c.assign(&e1, 3.0).unwrap();
    assert_eq!(c.last_speaker(), Some(1));
    let snap = c.merge(1, 0).unwrap();
    assert_eq!(c.last_speaker(), Some(0));
    c.restore(snap).unwrap();
    assert_eq!(c.last_speaker(), Some(1), "期间没有新归属：last 还原");

    let snap = c.merge(1, 0).unwrap();
    let a = c.assign(&e0, 3.0).unwrap(); // 距合并质心 ≈0.29 < update_distance：更新质心
    assert_eq!(a.kind, AssignKind::Updated);
    c.restore(snap).unwrap();
    let kept = c.cluster(0).unwrap();
    assert_eq!(kept.raw_len(), 2, "合并后新增的嵌入保留");
    assert!((kept.secs() - 6.0).abs() < 1e-5, "合并后新增的时长保留");
    assert_eq!(kept.updates(), 2);
    assert_eq!(c.last_speaker(), Some(0), "期间有新归属：last 不动");
    assert_eq!(c.len(), 2);
}

#[test]
fn diar_merge_recomputes_centroid_from_raw_and_restores() {
    let (e0, e1) = (basis(8, 0), basis(8, 1));
    let mut c = IncrementalClusterer::new(DiarConfig::default()).unwrap();
    c.assign(&e0, 3.0).unwrap();
    c.assign(&e1, 3.0).unwrap();
    let snap = c.merge(1, 0).unwrap();
    assert_eq!((snap.from_id(), snap.into_id()), (1, 0));
    assert_eq!(c.len(), 1);
    assert!(c.cluster(1).is_none());
    let m = c.cluster(0).unwrap();
    assert_eq!(m.raw_len(), 2);
    let h = std::f32::consts::FRAC_1_SQRT_2;
    assert!((m.centroid()[0] - h).abs() < 1e-5 && (m.centroid()[1] - h).abs() < 1e-5);
    assert!((m.secs() - 6.0).abs() < 1e-5);
    // 非法合并。
    assert_eq!(c.merge(0, 0).unwrap_err(), DiarError::UnknownSpeaker);
    assert_eq!(c.merge(9, 0).unwrap_err(), DiarError::UnknownSpeaker);
    // 撤销。
    c.restore(snap).unwrap();
    assert_eq!(c.len(), 2);
    assert_eq!(c.cluster(0).unwrap().centroid(), &e0[..]);
    assert_eq!(c.cluster(1).unwrap().centroid(), &e1[..]);
}

#[test]
fn diar_merge_truncates_raw_to_latest_50() {
    let mut r = Lcg(77);
    let (ca, cb) = (rand_unit(&mut r, 64), rand_unit(&mut r, 64));
    let mut c = IncrementalClusterer::new(DiarConfig::default()).unwrap();
    for _ in 0..40 {
        c.assign(&sample(&mut r, &ca, 0.03), 3.0).unwrap();
        c.assign(&sample(&mut r, &cb, 0.03), 3.0).unwrap();
    }
    assert_eq!(c.len(), 2);
    c.merge(1, 0).unwrap();
    assert_eq!(c.cluster(0).unwrap().raw_len(), 50);
}

#[test]
fn diar_mergeable_pairs_by_centroid_distance() {
    // assign_distance 取小，让两个相近的人在线上被分成两簇。
    let cfg = DiarConfig {
        assign_distance: 0.1,
        update_distance: 0.05,
        merge_distance: 0.40, // 测试机制：默认 0.30 与构造距离 0.3 贴边
        ..DiarConfig::default()
    };
    let (u, v) = (basis(8, 0), basis(8, 1));
    let mut c = IncrementalClusterer::new(cfg).unwrap();
    c.assign(&u, 3.0).unwrap();
    c.assign(&at_distance(&u, &v, 0.3), 3.0).unwrap();
    c.assign(&basis(8, 5), 3.0).unwrap();
    assert_eq!(c.len(), 3);
    // merge_distance 取 0.40（见上 cfg）：只有前两簇够近，into 取小 id。
    let pairs = c.mergeable_pairs();
    assert_eq!(pairs.len(), 1);
    assert_eq!((pairs[0].0, pairs[0].1), (1, 0));
}

#[test]
fn diar_edge_inputs_do_not_change_state() {
    let mut c = IncrementalClusterer::new(DiarConfig::default()).unwrap();
    assert_eq!(c.assign(&[], 3.0).unwrap_err(), DiarError::EmptyInput);
    assert_eq!(c.assign(&[0.0; 8], 3.0).unwrap_err(), DiarError::ZeroNorm);
    let mut nan = basis(8, 0);
    nan[3] = f32::NAN;
    assert_eq!(c.assign(&nan, 3.0).unwrap_err(), DiarError::NonFinite);
    let mut inf = basis(8, 0);
    inf[2] = f32::INFINITY;
    assert_eq!(c.assign(&inf, 3.0).unwrap_err(), DiarError::NonFinite);
    assert_eq!(
        c.assign(&basis(8, 0), f32::NAN,).unwrap_err(),
        DiarError::InvalidDuration
    );
    assert_eq!(
        c.assign(&basis(8, 0), -1.0).unwrap_err(),
        DiarError::InvalidDuration
    );
    assert!(c.is_empty());
    assert_eq!(c.dim(), None, "失败的输入不得锁定维度");

    c.assign(&basis(8, 0), 3.0).unwrap();
    let before = c.cluster(0).unwrap().clone();
    assert_eq!(
        c.assign(&basis(16, 0), 3.0).unwrap_err(),
        DiarError::DimMismatch {
            expected: 8,
            got: 16
        }
    );
    assert_eq!(c.cluster(0).unwrap(), &before);
    assert_eq!(c.len(), 1);
    // 时长为 0 的合法嵌入：太短，沿用上一说话人。
    let a = c.assign(&basis(8, 3), 0.0).unwrap();
    assert_eq!(a.kind, AssignKind::Carried);
}
