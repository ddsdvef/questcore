//! 跨模块集成单测（纯逻辑与真实 Codec 函数指针往返）。

use std::collections::{BTreeMap, BTreeSet};

use mod_api::{AttachmentCodec, AttachmentSyncCodec, CodecContext};

use crate::progress::{self, QuestProgress, QuestStatus};
use crate::quest_def::{ObjType, QuestCatalog, build_catalog};

fn test_catalog() -> QuestCatalog {
    build_catalog(&[
        ("01.json", r##"{"id":"questcore:t1","title":"第一","objective":{"type":"craft","target":"#minecraft:planks","count":8},"prerequisites":[],"reward":{"type":"item","item":"minecraft:torch","count":8}}"##),
        ("02.json", r##"{"id":"questcore:t2","title":"第二","objective":{"type":"break","target":"minecraft:stone","count":10},"prerequisites":["questcore:t1"],"reward":{"type":"item","item":"minecraft:iron_ingot","count":2}}"##),
        ("03.json", r##"{"id":"questcore:t3","title":"第三","objective":{"type":"kill","target":"minecraft:zombie","count":3},"prerequisites":["questcore:t2"],"reward":{"type":"xp","count":30}}"##),
        ("04.json", r##"{"id":"questcore:t4","title":"第四","objective":{"type":"kill","target":"#minecraft:skeletons|minecraft:skeleton","count":2},"prerequisites":["questcore:t2"],"reward":{"type":"item","item":"minecraft:golden_apple","count":1}}"##),
    ])
}

#[test]
fn bundled_quests_all_load_clean() {
    let cat = build_catalog(crate::quests_gen::QUEST_SOURCES);
    assert!(cat.errors.is_empty(), "内置示例任务应零错误，实际: {:?}", cat.errors);
    assert_eq!(cat.quests.len(), 5);
    assert_eq!(cat.chapters.len(), 1);
}

#[test]
fn full_chain_progress_track_claim_and_independent_maps() {
    let c = test_catalog();
    let mut st = QuestProgress {
        tracked_id: Some("questcore:t1".into()),
        ..QuestProgress::default()
    };

    let planks = BTreeSet::from(["minecraft:oak_planks".to_string(), "#minecraft:planks".to_string()]);
    assert!(progress::advance(&mut st, &c, ObjType::Craft, &planks, 8));
    assert!(st.completed.contains("questcore:t1"));
    // t1 完成后自动追踪切到下一个已解锁未完成的 t2
    assert_eq!(st.tracked_id.as_deref(), Some("questcore:t2"));

    // 追踪前置未解锁的 t3 会被拒绝，已追踪状态保持 t2
    assert!(progress::set_tracked(&mut st, &c, Some("questcore:t3")).is_err());
    assert_eq!(st.tracked_id.as_deref(), Some("questcore:t2"));

    // 领奖 t1 一次成功，重复领奖被拒绝
    let qi0 = progress::can_claim(&mut st, &c, "questcore:t1").unwrap();
    progress::mark_claimed(&mut st, &c, qi0);
    assert_eq!(progress::status_of(&st, &c.quests, 0), QuestStatus::Completed);
    assert!(progress::can_claim(&mut st, &c, "questcore:t1").is_err());

    // t2 与 t4 进度互不覆盖
    let stone = BTreeSet::from(["minecraft:stone".to_string()]);
    let skel = BTreeSet::from(["minecraft:skeleton".to_string(), "#minecraft:skeletons".to_string()]);
    progress::advance(&mut st, &c, ObjType::Break, &stone, 4);
    // t4 前置是 t2：t2 未完成前 t4 仍锁定，不记进度
    progress::advance(&mut st, &c, ObjType::Kill, &skel, 1);
    assert_eq!(st.progress.get("questcore:t4"), None);

    // 完成 t2 解锁 t4 后，t2 与 t4 进度互不覆盖
    progress::advance(&mut st, &c, ObjType::Break, &stone, 6);
    assert!(st.completed.contains("questcore:t2"));
    progress::advance(&mut st, &c, ObjType::Kill, &skel, 1);
    assert_eq!(st.progress.get("questcore:t2"), Some(&10));
    assert_eq!(st.progress.get("questcore:t4"), Some(&1));

    // untrack 后无显式追踪，HUD 不画
    progress::untrack(&mut st);
    assert!(st.tracked_id.is_none());
}

#[test]
fn real_codec_structs_roundtrip_with_codec_context() {
    // 直接测试生产环境传给 register_attachment_type 的真实函数指针
    let disk_codec: AttachmentCodec<QuestProgress> = AttachmentCodec {
        encode: progress::encode_disk,
        decode: progress::decode_disk,
    };
    let sync_codec: AttachmentSyncCodec<QuestProgress> = AttachmentSyncCodec {
        encode: progress::encode_sync,
        decode: progress::decode_disk,
    };

    let c = crate::quest_def::catalog();
    let first_id = c.quests[0].id.clone();
    let second_id = c.quests[1].id.clone();
    let mut st = QuestProgress {
        tracked_id: Some(first_id.clone()),
        progress: BTreeMap::from([
            (first_id.clone(), c.quests[0].objective.count),
            (second_id.clone(), 3),
        ]),
        completed: BTreeSet::from([first_id.clone()]),
        rewarded: BTreeSet::from([first_id.clone()]),
    };
    progress::normalize(&mut st, c);

    let cx = CodecContext::empty();
    let disk_tag = (disk_codec.encode)(&st, &cx).unwrap().unwrap();
    let sync_tag = (sync_codec.encode)(&st, &cx, true).unwrap().unwrap();
    assert_eq!(disk_tag, sync_tag);
    assert_eq!((disk_codec.decode)(&disk_tag, &cx).unwrap(), st);
    assert_eq!((sync_codec.decode)(&sync_tag, &cx).unwrap(), st);
}
