//! diar 测试：命名回填与离线聚类。

use super::*;

// ---------- 命名回填 ----------

#[test]
fn diar_naming_bidirectional_unique() {
    let (e0, e1) = (basis(4, 0), basis(4, 1));
    let clusters: Vec<(SpeakerId, &[f32])> = vec![(0, &e0[..]), (1, &e1[..])];
    let ps = vec![
        profile(7, "名甲", at_distance(&e0, &basis(4, 3), 0.05)),
        profile(8, "名乙", e1.clone()),
    ];
    let m = match_names(&clusters, &ps, 0.62, 0.08);
    assert_eq!(m.len(), 2);
    assert_eq!((m[0].cluster, m[0].profile), (0, 7));
    assert_eq!((m[1].cluster, m[1].profile), (1, 8));
    assert!(m[0].score > 0.9);
}

#[test]
fn diar_naming_conflict_only_best_cluster_wins() {
    // 两个簇都最像同一个声纹：较远的那个反向检查失败，不配对。
    let e0 = basis(4, 0);
    let far = normalize(vec![1.0, 1.0, 0.0, 0.0]);
    let clusters: Vec<(SpeakerId, &[f32])> = vec![(0, &e0[..]), (1, &far[..])];
    let ps = vec![profile(1, "名甲", e0.clone())];
    let m = match_names(&clusters, &ps, 0.62, 0.08);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].cluster, 0);
}

#[test]
fn diar_naming_close_clusters_fail_gap_both_ways() {
    // 两簇与声纹都很近、差距 < gap：宁可都不命名。
    let e0 = basis(4, 0);
    let near = at_distance(&e0, &basis(4, 1), 0.02);
    let clusters: Vec<(SpeakerId, &[f32])> = vec![(0, &e0[..]), (1, &near[..])];
    let ps = vec![profile(1, "名甲", e0.clone())];
    assert!(match_names(&clusters, &ps, 0.62, 0.08).is_empty());
}

#[test]
fn diar_naming_tie_and_low_score_rejected() {
    let e0 = basis(4, 0);
    let clusters: Vec<(SpeakerId, &[f32])> = vec![(0, &e0[..])];
    // 两个声纹完全相同 → 平局，不配（即使 gap 设 0）。
    let ps = vec![
        profile(1, "名甲", e0.clone()),
        profile(2, "名乙", e0.clone()),
    ];
    assert!(match_names(&clusters, &ps, 0.62, 0.0).is_empty());
    assert!(match_names(&clusters, &ps, 0.62, 0.08).is_empty());
    // 分数不够。
    let ps = vec![profile(3, "名丙", basis(4, 1))];
    assert!(match_names(&clusters, &ps, 0.62, 0.08).is_empty());
    // 参数非法 / 声纹含 NaN / 无声纹。
    assert!(match_names(&clusters, &ps, f32::NAN, 0.08).is_empty());
    let bad = vec![profile(4, "名丁", vec![f32::NAN; 4])];
    assert!(match_names(&clusters, &bad, 0.62, 0.08).is_empty());
    assert!(match_names(&clusters, &[], 0.62, 0.08).is_empty());
}

// ---------- 离线聚类 ----------

fn flat_unit_samples(n: usize, per: usize, seed: u64) -> (Vec<f32>, Vec<usize>) {
    let dim = 64;
    let cs = centers(n, dim, seed);
    let mut r = Lcg(seed ^ 0x1234);
    let mut pts = Vec::new();
    let mut truth = Vec::new();
    for _ in 0..per {
        for (t, c) in cs.iter().enumerate() {
            pts.extend(normalize(sample(&mut r, c, 0.05)));
            truth.push(t);
        }
    }
    (pts, truth)
}

#[test]
fn diar_offline_matches_online_partition() {
    let (c_on, pairs) = run_online(3, 12, 22);
    assert_eq!(c_on.len(), 3);
    let (pts, truth) = flat_unit_samples(3, 12, 22);
    let labels = average_linkage(&pts, 64, 0.65, 8).unwrap();
    assert_eq!(labels.len(), pairs.len());
    for i in 0..labels.len() {
        for j in (i + 1)..labels.len() {
            let online = pairs[i].1 == pairs[j].1;
            let offline = labels[i] == labels[j];
            assert_eq!(online, offline, "第 {i}/{j} 段在线与离线结论不一致");
            assert_eq!(offline, truth[i] == truth[j]);
        }
    }
}

#[test]
fn diar_offline_respects_max_clusters_and_edges() {
    let (pts, _) = flat_unit_samples(4, 5, 99);
    let labels = average_linkage(&pts, 64, 0.65, 2).unwrap();
    let mut k = labels.clone();
    k.sort_unstable();
    k.dedup();
    assert_eq!(k.len(), 2, "超过 max_clusters 必须继续合并");
    assert_eq!(
        average_linkage(&[], 4, 0.65, 8).unwrap(),
        Vec::<usize>::new()
    );
    assert!(average_linkage(&[1.0; 5], 4, 0.65, 8).is_err());
    assert_eq!(
        average_linkage(&[f32::NAN; 4], 4, 0.65, 8).unwrap_err(),
        DiarError::NonFinite
    );
    assert!(average_linkage(&[1.0; 4], 0, 0.65, 8).is_err());
    assert!(average_linkage(&[1.0; 4], 4, f32::NAN, 8).is_err());
    let big = vec![1.0f32; MAX_OFFLINE_POINTS + 1];
    assert_eq!(
        average_linkage(&big, 1, 0.65, 8).unwrap_err(),
        DiarError::TooManyPoints {
            max: MAX_OFFLINE_POINTS,
            got: MAX_OFFLINE_POINTS + 1
        }
    );
}
