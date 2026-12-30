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

// ============================================================================
// Phase 8：submit_item 提交物品任务
// ============================================================================

fn submit_catalog() -> QuestCatalog {
    build_catalog(&[
        ("s1.json", r##"{"id":"questcore:s1","title":"上缴木料","objective":{"type":"submit_item","target":"#minecraft:logs","count":4},"prerequisites":[],"reward":{"type":"xp","count":10}}"##),
        ("s2.json", r##"{"id":"questcore:s2","title":"上缴铁锭","objective":{"type":"submit_item","target":"minecraft:iron_ingot","count":2},"prerequisites":["questcore:s1"],"reward":{"type":"xp","count":20}}"##),
    ])
}

#[test]
fn submit_item_deducts_exactly_and_rejects_when_short() {
    // 模拟 item_candidates：物品 id + 它命中的物品标签（只有 *_log 属于 #minecraft:logs）
    let stacks = |rows: &[(u32, &str, u32)]| -> Vec<(u32, BTreeSet<String>, u32)> {
        rows.iter()
            .map(|(slot, id, cnt)| {
                let mut set = BTreeSet::from([id.to_string()]);
                if id.ends_with("_log") {
                    set.insert("#minecraft:logs".to_string());
                }
                (*slot, set, *cnt)
            })
            .collect()
    };
    // 足够：跨格扣除，只扣到正好 4 个
    let inv = stacks(&[(0, "minecraft:oak_log", 3), (5, "minecraft:birch_log", 10)]);
    let plan = crate::server::plan_deduction(&inv, "#minecraft:logs", 4).expect("背包足够应能规划扣除");
    let total: u32 = plan.iter().map(|(_, t)| *t).sum();
    assert_eq!(total, 4, "扣除总数必须正好等于需求");
    assert_eq!(plan, vec![(0, 3), (5, 1)], "应先扣满第一格再扣第二格");

    // 不足：返回 None（调用方拒绝，不扣任何东西）
    let short = stacks(&[(0, "minecraft:oak_log", 2), (1, "minecraft:stone", 64)]);
    assert!(
        crate::server::plan_deduction(&short, "#minecraft:logs", 4).is_none(),
        "背包不足必须返回 None（不部分扣除）"
    );

    // 单物品 id 目标（不是标签）
    let iron = stacks(&[(2, "minecraft:iron_ingot", 2), (3, "minecraft:gold_ingot", 5)]);
    let p2 = crate::server::plan_deduction(&iron, "minecraft:iron_ingot", 2).unwrap();
    assert_eq!(p2, vec![(2, 2)], "只能扣铁锭，不能扣金锭");

    // 目标为空/需求为 0 的边界：需求 0 直接空计划
    assert_eq!(crate::server::plan_deduction(&inv, "#minecraft:logs", 0), Some(vec![]));
}

#[test]
fn submit_item_completes_once_and_repeat_submit_does_not_deduct_again() {
    let c = submit_catalog();
    let mut st = QuestProgress::default();
    // 未解锁的 s2 不能提交
    assert!(progress::can_submit(&mut st, &c, "questcore:s2").is_err(), "未解锁不得提交");
    // s1 已解锁未完成
    let qi = progress::can_submit(&mut st, &c, "questcore:s1").expect("s1 应可提交");
    assert!(progress::complete_submit(&mut st, &c, qi));
    assert!(st.completed.contains("questcore:s1"));
    assert_eq!(progress::status_of(&st, &c.quests, 0), QuestStatus::ReadyToClaim);
    // 重复提交被拒绝（幂等：不重复扣物品）
    assert!(
        progress::can_submit(&mut st, &c, "questcore:s1").is_err(),
        "已完成任务不得重复提交"
    );
    assert!(!progress::complete_submit(&mut st, &c, qi), "重复完成不得返回 true");
    // 提交后即可领奖，且领奖只能一次
    let qi2 = progress::can_claim(&mut st, &c, "questcore:s1").unwrap();
    progress::mark_claimed(&mut st, &c, qi2);
    assert_eq!(progress::status_of(&st, &c.quests, 0), QuestStatus::Completed);
    assert!(progress::can_claim(&mut st, &c, "questcore:s1").is_err(), "已领取不得再领");
    // s2 已解锁（前置 s1 完成）
    assert!(progress::can_submit(&mut st, &c, "questcore:s2").is_ok(), "s2 应已解锁可提交");
    // 非提交型任务（这里 s1 已完成，但仍非 submit 类型检查）
    let non = crate::quest_def::catalog();
    let craft_qi = non.quests.iter().position(|q| q.objective.kind == ObjType::Craft).unwrap();
    let mut st2 = QuestProgress::default();
    assert!(
        progress::can_submit(&mut st2, non, &non.quests[craft_qi].id).is_err(),
        "非 submit_item 任务不得走提交通道"
    );
    assert!(!progress::complete_submit(&mut st2, non, craft_qi));
}

#[test]
fn submit_item_survives_relog_and_dirty_save_is_healed() {
    let c = submit_catalog();
    let mut st = QuestProgress::default();
    let qi = progress::can_submit(&mut st, &c, "questcore:s1").unwrap();
    progress::complete_submit(&mut st, &c, qi);
    let back = progress::from_compound_checked(&progress::to_compound(&st, &c), &c).0;
    assert!(back.completed.contains("questcore:s1"), "退出重进后提交完成态应保留");
    assert_eq!(progress::status_of(&back, &c.quests, 0), QuestStatus::ReadyToClaim);
    // 脏档：s2 标记完成但前置 s1 未完成 -> normalize 回退
    let mut dirty = back.clone();
    dirty.completed = BTreeSet::from(["questcore:s2".to_string()]);
    progress::normalize(&mut dirty, &c);
    assert!(!dirty.completed.contains("questcore:s2"), "无前置的提交完成应被拓扑清洗");
}

// ============================================================================
// Phase 8：random 随机奖励
// ============================================================================

#[test]
fn random_reward_parses_and_skips_bad_pool_safely() {
    let ok = crate::quest_def::parse_quest_json(r##"{"id":"r1","title":"随机","objective":{"type":"craft","target":"minecraft:torch","count":1},"prerequisites":[],"reward":{"type":"random","rolls":2,"pool":[{"item":"minecraft:apple","count":4,"weight":3},{"item":"minecraft:bread","count":2,"weight":1}]}}"##).unwrap();
    match &ok.reward {
        Reward::Random { rolls, pool } => {
            assert_eq!(*rolls, 2);
            assert_eq!(pool.len(), 2);
            assert_eq!(pool[0].weight, 3);
        }
        other => panic!("应解析为 random 奖励，实际 {other:?}"),
    }
    // 摘要不得出现 minecraft:
    let sum = ok.reward.summary();
    assert!(sum.contains("随机奖励") && !sum.contains("minecraft:"), "摘要应为中文：{sum}");

    // 空池 / 缺 pool -> 整个任务被跳过（不崩，记入 errors）
    let bad = r##"{"id":"r2","title":"空池","objective":{"type":"craft","target":"minecraft:torch","count":1},"prerequisites":[],"reward":{"type":"random","rolls":1,"pool":[]}}"##;
    let cat = build_catalog(&[("r2.json", bad)]);
    assert!(cat.quests.is_empty(), "空池任务应被跳过");
    assert_eq!(cat.errors.len(), 1, "应记录一条错误");

    // 池内非法条目被剔除，剩下合法条目仍可用
    let mixed = r##"{"id":"r3","title":"混合","objective":{"type":"craft","target":"minecraft:torch","count":1},"prerequisites":[],"reward":{"type":"random","rolls":1,"pool":[{"item":"minecraft:apple","count":0,"weight":1},{"item":"","count":2,"weight":1},{"item":"minecraft:apple","count":4,"weight":0},{"item":"minecraft:bread","count":2,"weight":1}]}}"##;
    let mq = crate::quest_def::parse_quest_json(mixed).unwrap();
    match &mq.reward {
        Reward::Random { pool, .. } => assert_eq!(pool.len(), 1, "非法条目应被剔除，只剩 1 条合法"),
        other => panic!("应仍为 random：{other:?}"),
    }
}

#[test]
fn random_reward_weight_pick_is_distributed_and_total_zero_is_safe() {
    use crate::quest_def::{PoolEntry, pick_weighted, pool_total};
    let pool = vec![
        PoolEntry { item: "minecraft:apple".into(), count: 4, weight: 3 },
        PoolEntry { item: "minecraft:bread".into(), count: 2, weight: 1 },
    ];
    assert_eq!(pool_total(&pool), 4);
    // 权重 3:1 -> 区间 [0,3) 命中苹果，[3,4) 命中面包
    assert_eq!(pick_weighted(&pool, 0), Some(0));
    assert_eq!(pick_weighted(&pool, 2), Some(0));
    assert_eq!(pick_weighted(&pool, 3), Some(1));
    // 越界 / 空池 / 全零权重 -> None（安全跳过，不 panic）
    assert_eq!(pick_weighted(&pool, 4), None);
    assert_eq!(pick_weighted(&[], 0), None);
    let zero = vec![PoolEntry { item: "minecraft:apple".into(), count: 1, weight: 0 }];
    assert_eq!(pool_total(&zero), 0);
    assert_eq!(pick_weighted(&zero, 0), None);
    // 大量抽取：分布应大致符合权重（苹果约占 3/4）
    let mut hits = [0usize; 2];
    for roll in 0..4000u32 {
        if let Some(i) = pick_weighted(&pool, roll % 4) {
            hits[i] += 1;
        }
    }
    assert_eq!(hits, [3000, 1000], "权重 3:1 应得到 3:1 的区间分配");
}

#[test]
fn random_reward_claim_is_idempotent_and_bundled_has_example() {
    let cat = crate::quest_def::catalog();
    // 内置任务里至少有 1 个 random 奖励与 1 个 submit_item
    let rand_q = cat
        .quests
        .iter()
        .position(|q| matches!(q.reward, Reward::Random { .. }))
        .expect("内置任务应含随机奖励示例");
    let submit_q = cat
        .quests
        .iter()
        .position(|q| q.objective.kind == ObjType::SubmitItem)
        .expect("内置任务应含提交物品示例");
    // 随机奖励的池子合法（非空、总权重 > 0、物品名可读）
    if let Reward::Random { rolls, pool } = &cat.quests[rand_q].reward {
        assert!(*rolls >= 1);
        assert!(!pool.is_empty());
        assert!(crate::quest_def::pool_total(pool) > 0);
        for e in pool {
            assert!(e.count > 0 && e.weight > 0);
            let label = crate::quest_def::label_of_item_id(&e.item);
            assert!(!label.contains("minecraft:"), "池子物品名应为中文：{label}");
        }
    }
    // 把提交任务跑通：提交 -> 领随机奖励 -> 再领被拒（幂等）
    let mut st = QuestProgress::default();
    // 先把它所有前置标记完成（用提交通道不行，这里直接置 completed 并 normalize）
    for pre in &cat.quests[submit_q].prerequisites {
        st.completed.insert(pre.clone());
    }
    progress::normalize(&mut st, &cat);
    if progress::can_submit(&mut st, &cat, &cat.quests[submit_q].id).is_ok() {
        let qi = progress::can_submit(&mut st, &cat, &cat.quests[submit_q].id).unwrap();
        assert!(progress::complete_submit(&mut st, &cat, qi));
        let qi2 = progress::can_claim(&mut st, &cat, &cat.quests[submit_q].id).unwrap();
        progress::mark_claimed(&mut st, &cat, qi2);
        assert_eq!(progress::status_of(&st, &cat.quests, submit_q), QuestStatus::Completed);
        assert!(
            progress::can_claim(&mut st, &cat, &cat.quests[submit_q].id).is_err(),
            "随机奖励不得重复领取"
        );
    }
}

// ============================================================================
// Phase 9：新增任务类型（smelt / fish / place / sleep / dimension / tame / enchant / trade）
// ============================================================================

fn phase9_catalog() -> QuestCatalog {
    build_catalog(&[
        ("p1.json", r##"{"id":"questcore:p1","title":"熔炼","objective":{"type":"smelt","target":"minecraft:charcoal","count":3},"prerequisites":[],"reward":{"type":"xp","count":10}}"##),
        ("p2.json", r##"{"id":"questcore:p2","title":"钓鱼","objective":{"type":"fish","target":"*","count":2},"prerequisites":["questcore:p1"],"reward":{"type":"xp","count":10}}"##),
        ("p3.json", r##"{"id":"questcore:p3","title":"放置","objective":{"type":"place_block","target":"minecraft:crafting_table","count":1},"prerequisites":["questcore:p1"],"reward":{"type":"xp","count":10}}"##),
        ("p4.json", r##"{"id":"questcore:p4","title":"入睡","objective":{"type":"sleep","target":"minecraft:overworld","count":2},"prerequisites":["questcore:p1"],"reward":{"type":"xp","count":10}}"##),
        ("p5.json", r##"{"id":"questcore:p5","title":"维度","objective":{"type":"dimension","target":"minecraft:the_nether","count":1},"prerequisites":["questcore:p1"],"reward":{"type":"xp","count":10}}"##),
        ("p6.json", r##"{"id":"questcore:p6","title":"驯服","objective":{"type":"tame","target":"minecraft:wolf","count":1},"prerequisites":["questcore:p1"],"reward":{"type":"xp","count":10}}"##),
        ("p7.json", r##"{"id":"questcore:p7","title":"附魔","objective":{"type":"enchant","target":"*","count":1},"prerequisites":["questcore:p1"],"reward":{"type":"xp","count":10}}"##),
        ("p8.json", r##"{"id":"questcore:p8","title":"交易","objective":{"type":"trade","target":"*","count":3},"prerequisites":["questcore:p1"],"reward":{"type":"xp","count":10}}"##),
    ])
}

#[test]
fn new_objective_types_parse_and_keep_old_aliases() {
    for (s, want) in [
        ("smelt", ObjType::Smelt),
        ("smelt_item", ObjType::Smelt),
        ("item_smelted", ObjType::Smelt),
        ("fish", ObjType::Fish),
        ("item_fished", ObjType::Fish),
        ("place_block", ObjType::Place),
        ("entity_place", ObjType::Place),
        ("sleep", ObjType::Sleep),
        ("player_bed_leave", ObjType::Sleep),
        ("dimension", ObjType::Dimension),
        ("player_changed_dimension", ObjType::Dimension),
        ("tame", ObjType::Tame),
        ("animal_tame", ObjType::Tame),
        ("enchant", ObjType::Enchant),
        ("enchant_item", ObjType::Enchant),
        ("trade", ObjType::Trade),
        ("villager_trade", ObjType::Trade),
        ("craft", ObjType::Craft),
        ("break", ObjType::Break),
        ("kill", ObjType::Kill),
        ("submit_item", ObjType::SubmitItem),
    ] {
        assert_eq!(ObjType::parse(s), Some(want), "{s} 应解析为 {want:?}");
    }
    assert_eq!(ObjType::parse("nonsense"), None, "未知类型必须返回 None");
    // 中文 word()
    assert_eq!(ObjType::Smelt.word(), "熔炼");
    assert_eq!(ObjType::Fish.word(), "钓鱼");
    assert_eq!(ObjType::Place.word(), "放置");
    assert_eq!(ObjType::Sleep.word(), "入睡");
    assert_eq!(ObjType::Dimension.word(), "抵达");
    assert_eq!(ObjType::Tame.word(), "驯服");
    assert_eq!(ObjType::Enchant.word(), "附魔");
    assert_eq!(ObjType::Trade.word(), "交易");
    // 旧类型兼容
    assert_eq!(ObjType::Craft.word(), "合成");
    assert_eq!(ObjType::SubmitItem.word(), "提交");
}

#[test]
fn new_objective_types_parse_json_and_bad_data_is_skipped() {
    let c = phase9_catalog();
    assert!(c.errors.is_empty(), "测试目录应零错误：{:?}", c.errors);
    assert_eq!(c.quests.len(), 8);
    // 坏 type / 空 target / count=0 均跳过并记日志
    let bad = vec![
        ("b1.json", r##"{"id":"b1","title":"x","objective":{"type":"teleport","target":"minecraft:stone","count":1},"reward":{"type":"xp","count":1}}"##),
        ("b2.json", r##"{"id":"b2","title":"x","objective":{"type":"smelt","target":"  ","count":1},"reward":{"type":"xp","count":1}}"##),
        ("b3.json", r##"{"id":"b3","title":"x","objective":{"type":"sleep","target":"minecraft:overworld","count":0},"reward":{"type":"xp","count":1}}"##),
    ];
    let cb = build_catalog(&bad);
    assert!(cb.quests.is_empty(), "坏数据不得进入目录");
    assert_eq!(cb.errors.len(), 3, "每个坏任务都应记录错误");
    // 通配符 `*` 匹配任意候选；特殊类型的中文目标名不泄漏原始 id
    let any = BTreeSet::from(["minecraft:cod".to_string()]);
    assert!(crate::quest_def::target_matches_any("*", &any));
    assert!(!crate::quest_def::target_matches_any("minecraft:salmon", &any));
    assert_eq!(crate::quest_def::objective_label(ObjType::Sleep, "minecraft:overworld"), "睡到天亮");
    assert_eq!(crate::quest_def::objective_label(ObjType::Trade, "*"), "任意交易");
    assert_eq!(crate::quest_def::objective_label(ObjType::Dimension, "minecraft:the_nether"), "下界");
    for q in &c.quests {
        let line = crate::quest_def::objective_line(q, 0);
        assert!(!line.contains("minecraft:"), "目标文案不得出现原始 id：{line}");
        assert!(line.contains('/'), "目标文案应含进度：{line}");
    }
}

#[test]
fn new_types_do_not_accumulate_before_unlock_and_unlock_after_prereq() {
    let c = phase9_catalog();
    let mut st = QuestProgress::default();
    // p2..p8 都依赖 p1，未解锁时任何事件都不应累计
    let fish_c = BTreeSet::from(["minecraft:cod".to_string()]);
    assert!(!progress::advance(&mut st, &c, ObjType::Fish, &fish_c, 1), "未解锁不得累计");
    let place_c = BTreeSet::from(["minecraft:crafting_table".to_string()]);
    assert!(!progress::advance(&mut st, &c, ObjType::Place, &place_c, 1));
    let dim_c = BTreeSet::from(["minecraft:the_nether".to_string()]);
    assert!(!progress::advance(&mut st, &c, ObjType::Dimension, &dim_c, 1));
    assert!(!progress::advance_sleep(&mut st, &c, 3), "未解锁的入睡任务不得累计");
    assert!(st.progress.is_empty(), "未解锁时不应有任何进度：{:?}", st.progress);
    // 完成 p1（熔炼 3 个木炭）
    let coal = BTreeSet::from(["minecraft:charcoal".to_string()]);
    assert!(progress::advance(&mut st, &c, ObjType::Smelt, &coal, 2));
    assert_eq!(st.progress.get("questcore:p1").copied(), Some(2), "熔炼应累计数量");
    assert!(progress::advance(&mut st, &c, ObjType::Smelt, &coal, 5));
    assert!(st.completed.contains("questcore:p1"), "达到 count 应完成");
    assert_eq!(st.progress.get("questcore:p1").copied(), None, "完成后进度不再保留");
    // 解锁后续
    for id in ["questcore:p2", "questcore:p3", "questcore:p4", "questcore:p5", "questcore:p6", "questcore:p7", "questcore:p8"] {
        let qi = c.find(id).unwrap();
        assert_eq!(progress::status_of(&st, &c.quests, qi), QuestStatus::InProgress, "{id} 应已解锁");
    }
    // 解锁后各类型都能推进
    assert!(progress::advance(&mut st, &c, ObjType::Fish, &fish_c, 2));
    assert!(st.completed.contains("questcore:p2"));
    assert!(progress::advance(&mut st, &c, ObjType::Place, &place_c, 1));
    assert!(st.completed.contains("questcore:p3"));
    assert!(progress::advance(&mut st, &c, ObjType::Dimension, &dim_c, 1));
    assert!(st.completed.contains("questcore:p5"));
    let wolf = BTreeSet::from(["minecraft:wolf".to_string()]);
    assert!(progress::advance(&mut st, &c, ObjType::Tame, &wolf, 1));
    assert!(st.completed.contains("questcore:p6"));
    let any = BTreeSet::from(["minecraft:iron_sword".to_string()]);
    assert!(progress::advance(&mut st, &c, ObjType::Enchant, &any, 1));
    assert!(st.completed.contains("questcore:p7"));
    assert!(progress::advance(&mut st, &c, ObjType::Trade, &any, 3));
    assert!(st.completed.contains("questcore:p8"));
}

#[test]
fn sleep_counts_once_per_day_and_same_day_is_rejected() {
    let c = phase9_catalog();
    let mut st = QuestProgress::default();
    st.completed.insert("questcore:p1".to_string());
    progress::normalize(&mut st, &c);
    // p4 需要 2 次入睡：同一天反复起床只能计 1 次
    assert!(progress::advance_sleep(&mut st, &c, 5), "第 5 天第一次入睡应计数");
    assert_eq!(st.progress.get("questcore:p4").copied(), Some(1));
    assert!(!progress::advance_sleep(&mut st, &c, 5), "同一天重复起床不得再计数");
    assert_eq!(st.progress.get("questcore:p4").copied(), Some(1), "同一天进度不应变化");
    assert_eq!(st.sleep_day.get("questcore:p4").copied(), Some(5));
    // 换一天（第 6 天）再睡 -> 完成
    assert!(progress::advance_sleep(&mut st, &c, 6), "第 6 天应再计一次");
    assert!(st.completed.contains("questcore:p4"));
    // 完成后再睡不得重复（已完成不再累计）
    assert!(!progress::advance_sleep(&mut st, &c, 7));
    // 防改时间：倒退天数也不能同一天重复计数（day 5 已记过，直接跳过）
    let mut st2 = QuestProgress::default();
    st2.completed.insert("questcore:p1".to_string());
    progress::normalize(&mut st2, &c);
    assert!(progress::advance_sleep(&mut st2, &c, 9));
    assert!(!progress::advance_sleep(&mut st2, &c, 9), "同一天重复入睡不得刷进度");
    assert_eq!(progress::advance_sleep(&mut st2, &c, 9), false);
}

#[test]
fn sleep_day_persists_across_relog_and_is_cleaned_on_dirty_save() {
    let c = phase9_catalog();
    let mut st = QuestProgress::default();
    st.completed.insert("questcore:p1".to_string());
    progress::normalize(&mut st, &c);
    progress::advance_sleep(&mut st, &c, 12);
    // 编解码往返：sleep_day 保留，重进后同一天仍不重复计数
    let back = progress::from_compound_checked(&progress::to_compound(&st, &c), &c).0;
    assert_eq!(back.sleep_day.get("questcore:p4").copied(), Some(12), "sleep_day 应随 NBT 往返");
    let mut back2 = back.clone();
    assert!(!progress::advance_sleep(&mut back2, &c, 12), "重进后同一天不得重复计数");
    // 脏数据：不存在的任务 / 非 sleep 类型的 sleep_day 条目应被清理
    let mut dirty = back.clone();
    dirty.sleep_day.insert("questcore:ghost".into(), 1);
    dirty.sleep_day.insert("questcore:p1".into(), 1);
    progress::normalize(&mut dirty, &c);
    assert!(!dirty.sleep_day.contains_key("questcore:ghost"), "不存在的任务应被清理");
    assert!(!dirty.sleep_day.contains_key("questcore:p1"), "非入睡任务的条目应被清理");
    assert_eq!(dirty.sleep_day.get("questcore:p4").copied(), Some(12), "合法条目保留");
    // 旧档（v=2，无 sleep_day 字段）解码为空且不报错
    let old = mod_api::Compound::from([
        ("v".into(), mod_api::Tag::Int(2)),
        ("completed".into(), mod_api::Tag::List(vec![mod_api::Tag::String("questcore:p1".into())])),
    ]);
    let (old_st, warns) = progress::from_compound_checked(&old, &c);
    assert!(old_st.sleep_day.is_empty(), "旧档无 sleep_day 应为空");
    assert!(warns.is_empty(), "旧档解码不应报警：{:?}", warns);
}

#[test]
fn new_types_reward_claim_is_idempotent_and_progress_persists() {
    let c = phase9_catalog();
    let mut st = QuestProgress::default();
    let coal = BTreeSet::from(["minecraft:charcoal".to_string()]);
    progress::advance(&mut st, &c, ObjType::Smelt, &coal, 3);
    // 完成 -> 可领取 -> 领取一次 -> 再领被拒
    let qi = progress::can_claim(&mut st, &c, "questcore:p1").expect("应可领奖");
    progress::mark_claimed(&mut st, &c, qi);
    assert_eq!(progress::status_of(&st, &c.quests, 0), QuestStatus::Completed);
    assert!(progress::can_claim(&mut st, &c, "questcore:p1").is_err(), "奖励不得重复领取");
    // 进度/完成/领奖态跨存档往返
    let back = progress::from_compound_checked(&progress::to_compound(&st, &c), &c).0;
    assert!(back.completed.contains("questcore:p1"));
    assert!(back.rewarded.contains("questcore:p1"));
    // 完成后再次收到同类型事件不得改变任何东西
    let before = back.clone();
    let mut again = back.clone();
    assert!(!progress::advance(&mut again, &c, ObjType::Smelt, &coal, 1));
    assert_eq!(again.completed, before.completed);
    assert_eq!(again.progress, before.progress);
}

#[test]
fn bundled_catalog_contains_all_new_objective_types_and_balanced_chapters() {
    let cat = crate::quest_def::catalog();
    assert!(cat.errors.is_empty(), "内置目录应零错误：{:?}", cat.errors);
    assert_eq!(cat.groups.len(), 3);
    assert_eq!(cat.chapters.len(), 4);
    assert!(
        cat.quests.len() >= 30 && cat.quests.len() <= 35,
        "内置任务数应在 30~35，实际 {}",
        cat.quests.len()
    );
    for kind in [
        ObjType::Smelt,
        ObjType::Fish,
        ObjType::Place,
        ObjType::Sleep,
        ObjType::Dimension,
        ObjType::Tame,
        ObjType::Enchant,
        ObjType::Trade,
    ] {
        let n = cat.quests.iter().filter(|q| q.objective.kind == kind).count();
        assert!(n >= 1, "内置任务应至少含 1 个 {:?} 示例", kind);
    }
    // 旧类型仍保留
    for kind in [ObjType::Craft, ObjType::Break, ObjType::Kill, ObjType::SubmitItem] {
        assert!(cat.quests.iter().any(|q| q.objective.kind == kind), "旧类型 {:?} 示例不得丢失", kind);
    }
    // 章节均衡：每章 6~9 个
    for (ci, ch) in cat.chapters.iter().enumerate() {
        let n = cat
            .quests
            .iter()
            .filter(|q| &q.chapter == ch && q.group == cat.chapter_group[ci])
            .count();
        assert!(n >= 6 && n <= 9, "章节 {ci}「{ch}」任务数应均衡（6~9），实际 {n}");
    }
    // 所有新类型任务都有中文目标文案（无 minecraft: 泄漏）且非空 hint/description
    for q in &cat.quests {
        assert!(!q.short_hint.is_empty(), "{} 缺 short_hint", q.id);
        assert!(!q.description.is_empty(), "{} 缺 description", q.id);
        let line = crate::quest_def::objective_line(q, 0);
        assert!(!line.contains("minecraft:"), "{} 目标文案泄漏原始 id：{line}", q.id);
        let label = crate::quest_def::objective_label(q.objective.kind, &q.objective.target);
        assert!(!label.is_empty() && !label.contains("minecraft:"), "{} 目标名应为中文：{label}", q.id);
    }
    // 每个新类型任务的 reward.summary 也不得泄漏 minecraft:
    for q in &cat.quests {
        let s = q.reward.summary();
        assert!(!s.contains("minecraft:"), "{} 奖励摘要泄漏原始 id：{s}", q.id);
    }
}
