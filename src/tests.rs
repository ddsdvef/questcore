//! Phase 1 MVP 纯逻辑单元测试（无 Host 依赖，可本地 `cargo test --lib` 运行）。

use crate::engine::{self, QuestStatus};
use crate::persist;
use crate::quest::ObjKind;
use crate::state::PlayerQuestState;

fn one_hot(qi: usize, kind: ObjKind) -> Vec<Vec<bool>> {
    let mut m = vec![Vec::new(); engine::quests().len()];
    for (i, q) in engine::quests().iter().enumerate() {
        m[i] = q.objectives.iter().map(|o| i == qi && o.kind == kind).collect();
    }
    m
}

#[test]
fn sample_quests_well_formed() {
    let qs = engine::quests();
    assert!(qs.len() >= 3, "至少应有 3 个示例任务");
    for (i, q) in qs.iter().enumerate() {
        assert!(q.id.starts_with("questcore:"), "id 需带命名空间: {}", q.id);
        assert!(q.order > 0);
        assert!(!q.title.is_empty());
        assert!(!q.objectives.is_empty(), "任务必须有目标: {}", q.id);
        for o in q.objectives {
            assert!(o.count > 0);
            assert!(!o.patterns.is_empty());
        }
        for r in q.requires {
            assert!(crate::quest::find_quest(qs, r).is_some(), "前置 {} 不存在", r);
            // 不能依赖排在后面或自身的任务，否则永远无法解锁
            let rqi = crate::quest::find_quest(qs, r).unwrap();
            assert!(qs[rqi].order < q.order || rqi < i, "前置顺序错误: {} -> {}", q.id, r);
        }
    }
    assert_eq!(qs[0].objectives[0].count, 10);
}

#[test]
fn first_quest_is_collect_10_logs_and_auto_tracked() {
    let mut st = PlayerQuestState::default();
    assert_eq!(engine::status_of(&st, 0), QuestStatus::Active);
    assert_eq!(engine::status_of(&st, 1), QuestStatus::Locked);
    assert_eq!(engine::status_of(&st, 2), QuestStatus::Locked);

    // 采集 1 次原木（命中 #minecraft:logs）
    let m = one_hot(0, ObjKind::Collect);
    let out = engine::advance_with_matches(&mut st, ObjKind::Collect, 1, &m);
    assert!(out.changed);
    assert_eq!(st.counts_of(0), Some(&[1u32][..]));
    assert!(out.grants.is_empty());
    assert!(out.completed_ids.is_empty());
    assert_eq!(out.auto_tracked.as_deref(), Some(engine::quests()[0].id));

    // 错误类型（破坏原木）不应推进 collect 目标
    let out_break = engine::advance_with_matches(&mut st, ObjKind::Break, 5, &one_hot(0, ObjKind::Break));
    assert!(!out_break.changed);
    assert_eq!(st.counts_of(0), Some(&[1u32][..]));

    // HUD 输出包含 x/y
    let hud = engine::hud_summary(&st);
    assert!(hud[0].text.contains("1/10"), "hud text: {}", hud[0].text);
}

#[test]
fn completion_grants_once_and_unlocks_prerequisites() {
    let mut st = PlayerQuestState::default();
    st.set_tracked(Some(0));

    // 一次拾取 4 个原木
    let out1 = engine::advance_with_matches(&mut st, ObjKind::Collect, 4, &one_hot(0, ObjKind::Collect));
    assert!(out1.changed);
    assert_eq!(st.counts_of(0), Some(&[4u32][..]));

    // 再拾取 6 个 → 满 10，完成并发奖励
    let out2 = engine::advance_with_matches(&mut st, ObjKind::Collect, 6, &one_hot(0, ObjKind::Collect));
    assert_eq!(out2.completed_ids, vec![engine::quests()[0].id.to_string()]);
    let items: Vec<_> = out2.grants.iter().filter_map(|g| g.item.clone()).collect();
    let xp: i32 = out2.grants.iter().map(|g| g.xp).sum();
    assert_eq!(items, vec![("minecraft:bread".to_string(), 4)]);
    assert_eq!(xp, 20);
    assert_eq!(engine::status_of(&st, 0), QuestStatus::Completed);
    assert_eq!(engine::status_of(&st, 1), QuestStatus::Active);
    assert_eq!(engine::status_of(&st, 2), QuestStatus::Active);
    // 当前追踪的任务完成了 → 自动切到下一个进行中的任务
    assert_eq!(st.tracked_index(), Some(1));

    // 已完成任务不再推进、不重复发奖
    let out3 = engine::advance_with_matches(&mut st, ObjKind::Collect, 50, &one_hot(0, ObjKind::Collect));
    assert!(!out3.changed);
    assert!(out3.grants.is_empty());
    assert!(out3.completed_ids.is_empty());
}

#[test]
fn track_rejects_locked_and_unknown() {
    let mut st = PlayerQuestState::default();
    assert!(engine::track(&mut st, "mine_stone").is_err());
    assert!(engine::track(&mut st, "questcore:not_exist").is_err());
    assert_eq!(engine::untrack(&mut st), false);
    st.set_tracked(Some(0));
    assert!(engine::untrack(&mut st));
    assert_eq!(st.tracked_index(), None);

    // 完成后带命名空间或短名均可追踪
    st.mark_done(0);
    assert!(engine::track(&mut st, "questcore:mine_stone").is_ok());
    assert!(engine::track(&mut st, "kill_zombies").is_ok());
    assert_eq!(st.tracked_index(), Some(2));
}

#[test]
fn matching_and_tags() {
    assert!(engine::matches_plain(&["minecraft:stone"], "minecraft:stone"));
    assert!(!engine::matches_plain(&["#minecraft:logs"], "minecraft:oak_log"));
    assert_eq!(engine::tag_patterns(&["#minecraft:logs", "minecraft:stone"]), vec!["minecraft:logs"]);
    assert_eq!(crate::quest::normalize_id("collect_logs"), "questcore:collect_logs");
    assert_eq!(crate::quest::normalize_id("questcore:collect_logs"), "questcore:collect_logs");
}

#[test]
fn persist_roundtrip_and_corrupt_input() {
    let mut st = PlayerQuestState::default();
    st.tracked = 2;
    st.mark_done(0);
    st.set_progress(1, vec![7]);
    st.set_progress(2, vec![3, 9]);

    let blob = persist::encode_bytes(&st);
    let back = persist::decode_bytes(&blob, st.tracked).expect("roundtrip decode");
    assert_eq!(back, st);

    // 截断数据必须返回 None 而不是 panic
    for cut in 0..blob.len() {
        assert!(persist::decode_bytes(&blob[..cut], st.tracked).is_none(), "cut={cut} 不应解码成功");
    }
    // 伪造超大计数（>4096 words）拒绝分配
    let mut evil = vec![0x01, 0x40]; // 0x4001 = 16385
    evil.extend_from_slice(&[0u8; 16]);
    assert!(persist::decode_bytes(&evil, 0).is_none());

    // trim_to 清理越界索引
    let mut dirty = st.clone();
    dirty.tracked = 999;
    dirty.progress.push(crate::state::QuestProgress { quest: 999, counts: vec![1] });
    dirty.done = vec![0xFFFF_FFFF; 10];
    dirty.trim_to(3);
    assert_eq!(dirty.tracked, 0);
    assert!(dirty.progress.iter().all(|p| p.quest < 3));
    assert!(dirty.done.len() <= 1);
}
