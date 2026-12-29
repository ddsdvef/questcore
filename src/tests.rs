//! 跨模块集成单测（纯逻辑与真实 Codec 函数指针往返）。

use std::collections::{BTreeMap, BTreeSet};

use mod_api::{AttachmentCodec, AttachmentSyncCodec, CodecContext};

use crate::progress::{self, QuestProgress, QuestStatus};
use crate::quest_def::{ObjType, QuestCatalog, Reward, build_catalog, quest_icon_id};

fn test_catalog() -> QuestCatalog {
    build_catalog(&[
        ("01.json", r##"{"id":"questcore:t1","title":"第一","objective":{"type":"craft","target":"#minecraft:planks","count":8},"prerequisites":[],"reward":{"type":"item","item":"minecraft:torch","count":8}}"##),
        ("02.json", r##"{"id":"questcore:t2","title":"第二","objective":{"type":"break","target":"minecraft:stone","count":10},"prerequisites":["questcore:t1"],"reward":{"type":"item","item":"minecraft:iron_ingot","count":2}}"##),
        ("03.json", r##"{"id":"questcore:t3","title":"第三","objective":{"type":"kill","target":"minecraft:zombie","count":3},"prerequisites":["questcore:t2"],"reward":{"type":"xp","count":30}}"##),
        ("04.json", r##"{"id":"questcore:t4","title":"第四","objective":{"type":"kill","target":"#minecraft:skeletons|minecraft:skeleton","count":2},"prerequisites":["questcore:t2"],"reward":{"type":"item","item":"minecraft:golden_apple","count":1}}"##),
    ])
}

#[test]
fn book_given_flag_roundtrips_and_old_save_defaults_to_false() {
    let c = crate::quest_def::catalog();
    let mut st = QuestProgress::default();
    assert!(!st.book_given, "全新存档 book_given 应为 false（首次进世界要发书）");
    st.book_given = true;
    let tag = progress::to_compound(&st, &c);
    let (back, _w) = progress::from_compound_checked(&tag, &c);
    assert!(back.book_given, "book_given 应随 NBT 往返");
    // 旧档（v=1，无 book_given 字段）解码后为 false，不崩
    let old = mod_api::Compound::from([
        ("v".into(), mod_api::Tag::Int(1)),
        ("tracked_id".into(), mod_api::Tag::String("questcore:craft_planks".into())),
    ]);
    let (old_st, _w2) = progress::from_compound_checked(&old, &c);
    assert!(!old_st.book_given, "旧档缺 book_given 应默认 false");
    assert!(old_st.progress.is_empty());
}

#[test]
fn bundled_quests_all_load_clean() {
    let cat = build_catalog(crate::quests_gen::QUEST_SOURCES);
    assert!(cat.errors.is_empty(), "内置任务应零错误，实际: {:?}", cat.errors);
    assert!(cat.quests.len() >= 18, "至少 3 章，实际 {} 任务", cat.quests.len());
    // 层级：章节组 -> 章节 -> 任务
    assert_eq!(cat.groups.len(), 3, "应为 3 个章节组，实际 {:?}", cat.groups);
    assert_eq!(cat.chapters.len(), 4, "应为 4 个章节，实际 {:?}", cat.chapters);
    assert_eq!(
        cat.chapter_group.len(),
        cat.chapters.len(),
        "chapter_group 必须与 chapters 一一对应"
    );
    assert_eq!(cat.group_chapters.len(), cat.groups.len(), "每个组应有章节列表");
    // 每个章节 4~8 个任务节点
    for (ci, ch) in cat.chapters.iter().enumerate() {
        let n = cat
            .quests
            .iter()
            .filter(|q| &q.chapter == ch && q.group == cat.chapter_group[ci])
            .count();
        assert!(n >= 4 && n <= 8, "章节 {ci}「{ch}」任务数应在 4~8，实际 {n}");
    }
    // 每个任务都有非空 group 与 chapter，且 chapter 归属自己声明的组
    for q in &cat.quests {
        assert!(!q.group.is_empty(), "{} 缺 group", q.id);
        assert!(!q.chapter.is_empty(), "{} 缺 chapter", q.id);
        let ci = cat.chapters.iter().position(|c| c == &q.chapter).unwrap();
        assert_eq!(&cat.chapter_group[ci], &q.group, "{} 的章节归属组不一致", q.id);
        let gi = cat.group_index_of_chapter(ci).unwrap();
        assert!(cat.group_chapters[gi].contains(&ci), "组应含该章节索引");
    }
    // 章节组下的章节数与章节组映射一致
    let mut all: Vec<usize> = cat.group_chapters.iter().flatten().copied().collect();
    all.sort_unstable();
    assert_eq!(all, (0..cat.chapters.len()).collect::<Vec<_>>(), "所有章节应恰好归属一个组");
}

#[test]
fn bundled_quests_have_branches_merges_and_full_metadata() {
    let cat = build_catalog(crate::quests_gen::QUEST_SOURCES);
    // 并行分支：至少一个任务拥有 >=2 个直接子任务
    let mut branch_parent = false;
    for q in &cat.quests {
        let children = cat.quests.iter().filter(|c| c.prerequisites.contains(&q.id)).count();
        if children >= 2 {
            branch_parent = true;
        }
    }
    assert!(branch_parent, "应存在并行分支（某个前置有多个后续）");
    // 汇聚：至少两个任务有 >=2 个前置
    let merges = cat.quests.iter().filter(|q| q.prerequisites.len() >= 2).count();
    assert!(merges >= 2, "应存在多前置汇聚节点，实际 {merges}");
    for q in &cat.quests {
        assert!(!q.subttitle.is_empty(), "{} 缺 subtitle", q.id);
        assert!(!q.short_hint.is_empty(), "{} 缺 short_hint", q.id);
        assert!(!q.icon.is_empty(), "{} 缺 icon", q.id);
        assert!(!q.description.is_empty(), "{} 缺 description", q.id);
        assert!(q.icon.contains(':'), "{} icon 应为完整物品 id", q.id);
        assert_eq!(quest_icon_id(q), q.icon, "显式 icon 应优先于目标推导");
    }
    let has_item = cat.quests.iter().any(|q| matches!(q.reward, Reward::Item { .. }));
    let has_xp = cat.quests.iter().any(|q| matches!(q.reward, Reward::Xp { .. }));
    assert!(has_item && has_xp, "奖励应同时含 item 与 xp");
}

#[test]
fn quest_book_item_resources_exist_and_are_valid() {
    use std::path::Path;
    use std::fs;
    let items = Path::new("assets/questcore/items/quest_book.json");
    let model = Path::new("assets/questcore/models/item/quest_book.json");
    let png = Path::new("assets/questcore/textures/item/quest_book.png");
    assert!(items.exists(), "缺少物品定义 assets/questcore/items/quest_book.json");
    assert!(model.exists(), "缺少物品模型 assets/questcore/models/item/quest_book.json");
    assert!(png.exists(), "缺少贴图 assets/questcore/textures/item/quest_book.png");
    let it = fs::read_to_string(&items).unwrap_or_default();
    assert!(it.contains("minecraft:model"), "物品定义应为 minecraft:model 节点：{it}");
    assert!(it.contains("questcore:item/quest_book"), "物品定义应指向 questcore:item/quest_book");
    let md = fs::read_to_string(&model).unwrap_or_default();
    assert!(md.contains("minecraft:item/generated"), "模型 parent 应为 minecraft:item/generated");
    assert!(md.contains("questcore:item/quest_book"), "模型 layer0 应指向 questcore:item/quest_book");
    let bytes = fs::read(&png).unwrap_or_default();
    assert!(bytes.len() > 60, "PNG 贴图不得为空");
    assert_eq!(&bytes[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a], "PNG 签名不对");
    assert_eq!(u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]), 16, "贴图宽应为 16");
    assert_eq!(bytes[24], 8, "位深应为 8");
    assert_eq!(bytes[25], 6, "颜色型应为 RGBA(6)");
    assert!(Path::new("assets/questcore/lang/zh_cn.json").exists(), "缺少中文语言文件");
    assert!(Path::new("assets/questcore/lang/en_us.json").exists(), "缺少英文语言文件");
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
    assert_eq!(progress::current_count(&st, &c.quests[1]), 10);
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
        ..QuestProgress::default()
    };
    progress::normalize(&mut st, c);

    let cx = CodecContext::empty();
    let disk_tag = (disk_codec.encode)(&st, &cx).unwrap().unwrap();
    let sync_tag = (sync_codec.encode)(&st, &cx, true).unwrap().unwrap();
    assert_eq!(disk_tag, sync_tag);
    assert_eq!((disk_codec.decode)(&disk_tag, &cx).unwrap(), st);
    assert_eq!((sync_codec.decode)(&sync_tag, &cx).unwrap(), st);
}


#[test]
fn dirty_legacy_save_never_shows_locked_with_progress_or_unlocked_children() {
    // 1:1 复刻截图旧档脏状态：completed 只有 mine_stone（其前置 craft_planks 未完成），progress 里 mine_stone=10
    let cat = crate::quest_def::catalog();
    let dirty_compound = mod_api::Compound::from([
        ("v".into(), mod_api::Tag::Int(1)),
        ("tracked_id".into(), mod_api::Tag::String("questcore:craft_pickaxe".into())),
        ("completed".into(), mod_api::Tag::List(vec![mod_api::Tag::String("questcore:mine_stone".into())])),
        ("unlocked".into(), mod_api::Tag::List(vec![
            mod_api::Tag::String("questcore:mine_stone".into()),
            mod_api::Tag::String("questcore:bogus_task".into()),
        ])),
        ("progress".into(), mod_api::Tag::List(vec![
            mod_api::Tag::compound([
                ("id", mod_api::Tag::String("questcore:mine_stone".into())),
                ("n", mod_api::Tag::Int(10)),
            ]),
            mod_api::Tag::compound([
                ("id", mod_api::Tag::String("questcore:kill_zombie".into())),
                ("n", mod_api::Tag::Int(2)),
            ]),
        ])),
        ("rewarded".into(), mod_api::Tag::List(vec![mod_api::Tag::String("questcore:craft_planks".into())])),
    ]);

    let (st, warnings) = progress::from_compound_checked(&dirty_compound, cat);
    assert!(!warnings.is_empty(), "脏 unlocked/progress 应产生 WARN 原因");

    let idx = |id: &str| cat.find(id).unwrap();
    // 矛盾 completed(mine_stone) 被回退 -> mine_stone 未解锁且进度归 0
    let qi_stone = idx("questcore:mine_stone");
    assert_eq!(progress::status_of(&st, &cat.quests, qi_stone), QuestStatus::Locked);
    assert_eq!(progress::current_count(&st, &cat.quests[qi_stone]), 0);

    // 子任务 craft_pickaxe / kill_zombie 前置未完成 -> 只能未解锁、进度 0
    for id in ["questcore:craft_pickaxe", "questcore:kill_zombie"] {
        let qi = idx(id);
        assert_eq!(progress::status_of(&st, &cat.quests, qi), QuestStatus::Locked);
        assert_eq!(progress::current_count(&st, &cat.quests[qi]), 0);
    }
    // 假的 rewarded 被清掉；craft_planks 无前置仍正常进行中
    let qi_planks = idx("questcore:craft_planks");
    assert_eq!(progress::status_of(&st, &cat.quests, qi_planks), QuestStatus::InProgress);
    // tracked_id 原指向未解锁的 craft_pickaxe -> 自动改选首个可追踪 craft_planks
    assert_eq!(st.tracked_id.as_deref(), Some("questcore:craft_planks"));

    // 任何状态下都不允许出现「非 InProgress/Completed 却 progress>0」
    for (qi, q) in cat.quests.iter().enumerate() {
        let status = progress::status_of(&st, &cat.quests, qi);
        let cur = progress::current_count(&st, q);
        if status == QuestStatus::Locked {
            assert_eq!(cur, 0);
        }
    }
}

#[test]
fn normalize_is_idempotent_and_relog_death_preserve() {
    let c = test_catalog();
    let mut st = QuestProgress {
        tracked_id: Some("questcore:t3".into()),
        progress: BTreeMap::from([
            ("questcore:t2".into(), 10),
            ("questcore:t3".into(), 2),
        ]),
        completed: BTreeSet::from(["questcore:t2".into()]), // t2 的前置 t1 没完成 -> 脏
        rewarded: BTreeSet::from(["questcore:t3".into()]),
        ..QuestProgress::default()
    };
    assert!(progress::normalize(&mut st, &c));
    assert!(!progress::normalize(&mut st, &c));
    assert!(st.completed.is_empty());
    assert!(st.rewarded.is_empty());
    assert_eq!(st.tracked_id.as_deref(), Some("questcore:t1"));

    // 正常做任务后：退出重进 NBT 往返 + 死亡 copy_on_death 均保持
    progress::advance(&mut st, &c, ObjType::Craft, &BTreeSet::from(["minecraft:oak_planks".into(), "#minecraft:planks".into()]), 8);
    progress::advance(&mut st, &c, ObjType::Break, &BTreeSet::from(["minecraft:stone".into()]), 4);
    progress::mark_claimed(&mut st, &c, 0); // 已领 t1

    let relog = progress::from_compound_checked(&progress::to_compound(&st, &c), &c).0;
    assert_eq!(relog, st);
    assert!(relog.completed.contains("questcore:t1"));
    assert!(relog.rewarded.contains("questcore:t1"));
    assert_eq!(progress::current_count(&relog, &c.quests[1]), 4);

    let respawn = progress::from_compound_checked(&progress::to_compound(&relog, &c), &c).0;
    assert_eq!(respawn, relog);
    assert!(progress::can_claim(&mut { let mut s = respawn.clone(); s }, &c, "questcore:t1").is_err(), "死后不能重复领 t1");
}
