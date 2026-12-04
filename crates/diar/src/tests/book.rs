//! diar 测试：说话人账本。

use super::*;

// ---------- 账本（镜像前端 reducer） ----------

fn book_with_utts() -> (SpeakerBook, SpeakerKey, SpeakerKey) {
    let mut b = SpeakerBook::new();
    let a = b.ensure_peer(0);
    let c = b.ensure_peer(1);
    b.record_utt(1, Some(a));
    b.record_utt(2, Some(a));
    b.record_utt(3, Some(c));
    b.record_utt(4, Some(SpeakerBook::ME));
    (b, a, c)
}

#[test]
fn diar_book_rename_rules() {
    let (mut b, a, c) = book_with_utts();
    assert_eq!(default_name("spk0"), "对方 A");
    assert_eq!(default_name("me"), "我");
    let e = b
        .apply(
            Action::Rename {
                key: a,
                name: "  名  甲 ".into(),
            },
            1,
        )
        .unwrap();
    assert!(matches!(e, LogEntry::Rename { to: Some(ref t), .. } if t == "名 甲"));
    assert_eq!(
        b.apply(
            Action::Rename {
                key: a,
                name: "名 甲".into()
            },
            2
        ),
        Err(BookError::Unchanged)
    );
    assert_eq!(
        b.apply(
            Action::Rename {
                key: c,
                name: "名 甲".into()
            },
            2
        ),
        Err(BookError::Duplicate)
    );
    assert_eq!(
        b.apply(
            Action::Rename {
                key: SpeakerBook::UNKNOWN,
                name: "x".into()
            },
            2
        ),
        Err(BookError::NotRenamable)
    );
    assert_eq!(
        b.apply(
            Action::Rename {
                key: c,
                name: "字".repeat(21)
            },
            2
        ),
        Err(BookError::TooLong)
    );
    assert_eq!(
        b.apply(
            Action::Rename {
                key: 99,
                name: "x".into()
            },
            2
        ),
        Err(BookError::NotFound)
    );
    // 默认称呼也参与重名检查：b 想叫“对方 B”是自己的默认名 → 无变化而非重名。
    assert_eq!(b.display_label(Some(c)), "对方 B");
    // 空串恢复默认。
    b.apply(
        Action::Rename {
            key: a,
            name: String::new(),
        },
        3,
    )
    .unwrap();
    assert_eq!(b.display_label(Some(a)), "对方 A");
}

#[test]
fn diar_book_merge_chain_and_errors() {
    let (mut b, a, c) = book_with_utts();
    assert_eq!(
        b.apply(
            Action::Merge {
                from: SpeakerBook::ME,
                into: a
            },
            1
        ),
        Err(BookError::NotMergeable)
    );
    assert_eq!(
        b.apply(
            Action::Merge {
                from: a,
                into: SpeakerBook::UNKNOWN
            },
            1
        ),
        Err(BookError::NotMergeable)
    );
    assert_eq!(
        b.apply(Action::Merge { from: a, into: a }, 1),
        Err(BookError::Same)
    );
    let e = b.apply(Action::Merge { from: a, into: c }, 2).unwrap();
    assert_eq!(e.backfill_count(), 2);
    assert_eq!(b.effective(1), Some(c));
    assert_eq!(b.raw_speaker(1), Some(Some(a)), "合并不改句子的原始归属");
    assert_eq!(
        b.apply(Action::Merge { from: a, into: c }, 3),
        Err(BookError::Merged)
    );
    assert_eq!(
        b.apply(Action::Merge { from: c, into: a }, 3),
        Err(BookError::TargetMerged)
    );
    assert_eq!(b.counts().get(&c), Some(&3));
    assert!(b.active().iter().all(|r| r.key != a));
}

#[test]
fn diar_book_reassign_one_and_all_same_with_undo_redo() {
    let (mut b, a, c) = book_with_utts();
    let e = b
        .apply(
            Action::Reassign {
                utt: 1,
                to: c,
                scope: Scope::One,
            },
            1,
        )
        .unwrap();
    assert_eq!(e.backfill_count(), 1);
    assert_eq!((b.effective(1), b.effective(2)), (Some(c), Some(a)));
    assert!(b.is_pinned(1) && !b.is_pinned(2));
    b.apply(Action::Undo, 2).unwrap();
    assert_eq!(b.effective(1), Some(a));
    assert!(!b.is_pinned(1));
    b.apply(Action::Redo, 3).unwrap();
    assert_eq!(b.effective(1), Some(c));
    b.apply(Action::Undo, 4).unwrap();
    // 新操作清空可恢复栈。
    b.apply(
        Action::Reassign {
            utt: 2,
            to: c,
            scope: Scope::AllSame,
        },
        5,
    )
    .unwrap();
    assert_eq!(b.apply(Action::Redo, 6), Err(BookError::NothingToRedo));
    assert_eq!((b.effective(1), b.effective(2)), (Some(c), Some(c)));
    b.apply(Action::Undo, 7).unwrap();
    assert_eq!((b.effective(1), b.effective(2)), (Some(a), Some(a)));
    b.apply(Action::Undo, 8).unwrap_err();
    // 限制。
    assert_eq!(
        b.apply(
            Action::Reassign {
                utt: 4,
                to: c,
                scope: Scope::One
            },
            9
        ),
        Err(BookError::NotMergeable)
    );
    assert_eq!(
        b.apply(
            Action::Reassign {
                utt: 1,
                to: SpeakerBook::ME,
                scope: Scope::One
            },
            9
        ),
        Err(BookError::NotMergeable)
    );
    assert_eq!(
        b.apply(
            Action::Reassign {
                utt: 1,
                to: a,
                scope: Scope::One
            },
            9
        ),
        Err(BookError::Unchanged)
    );
    assert_eq!(
        b.apply(
            Action::Reassign {
                utt: 77,
                to: a,
                scope: Scope::One
            },
            9
        ),
        Err(BookError::NotFound)
    );
}

#[test]
fn diar_book_undo_merge_and_rename() {
    let (mut b, a, c) = book_with_utts();
    b.apply(
        Action::Rename {
            key: c,
            name: "名乙".into(),
        },
        1,
    )
    .unwrap();
    b.apply(Action::Merge { from: a, into: c }, 2).unwrap();
    b.apply(Action::Undo, 3).unwrap();
    assert_eq!(b.effective(1), Some(a));
    b.apply(Action::Undo, 4).unwrap();
    assert_eq!(b.display_label(Some(c)), "对方 B");
    assert_eq!(b.apply(Action::Undo, 5), Err(BookError::NothingToUndo));
}

#[test]
fn diar_book_recluster_skips_pinned_and_me_and_undoes() {
    let (mut b, a, c) = book_with_utts();
    b.apply(
        Action::Reassign {
            utt: 1,
            to: c,
            scope: Scope::One,
        },
        1,
    )
    .unwrap();
    let e = b
        .apply_recluster(
            &[(1, a), (2, c), (3, c), (4, c), (5, c), (2, SpeakerBook::ME)],
            2,
        )
        .unwrap();
    // utt1 已钉住、utt3 已在目标、utt4 是“我”、utt5 不存在、最后一条目标是 me：只有 utt2 被改。
    assert_eq!(e.backfill_count(), 1);
    assert_eq!(
        (b.effective(1), b.effective(2), b.effective(4)),
        (Some(c), Some(c), Some(SpeakerBook::ME))
    );
    b.apply(Action::Undo, 3).unwrap();
    assert_eq!(b.effective(2), Some(a));
    assert!(b.apply_recluster(&[(2, a)], 4).is_none());
}
