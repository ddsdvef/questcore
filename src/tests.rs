//! 纯逻辑与附件编解码单元测试（无游戏进程依赖，本地 `cargo test --lib` 运行）。
//!
//! 覆盖：
//! 1. 状态一致性 Bug 根因回归：打开任务屏（`playing()==false` 但 `local_player` 存在）绝不清缓存，
//!    HUD 与任务屏共用同一份同步副本计算 completed / unlocked / 行状态 / 追踪任务；
//! 2. 完成第一步后：completed = 1/3，第二、三步均解锁且行状态不再是「未解锁」，自动追踪跳到第二步；
//! 3. id 规范化：带/不带 `questcore:` 命名空间前缀的前置、completed、tracked 都能正确匹配；
//! 4. 真实 `AttachmentCodec` 与 `AttachmentSyncCodec`（含函数指针与 `CodecContext::empty()`）NBT 往返，
//!    字段 `completed` / `unlocked` / `tracked_id` / `cur[].id,current,target` 完整保留，持久化与同步编码一致；
//! 5. 自动追踪只从已解锁未完成任务中选；全部完成时自动追踪为 None 且 HUD 无行；
//! 6. v1 旧字节格式存档（含真机采集到的真实字节样本）自动迁移到 v2 模型；
//! 7. 分类、优先级排序、节点树布局（显式坐标 / 前置深度分列 / 跨分类前置标记 / 视口裁剪）。

use crate::engine::{self, QuestStatus};
use crate::persist;
use crate::quest::{canon_id, find_quest, ObjKind, ObjectiveDef, QuestDef};
use crate::screen::status_badge_text;
use crate::state::PlayerQuestState;
use crate::tree::{layout_tree_in, NODE_H, NODE_W};
use mod_api::{AttachmentCodec, AttachmentSyncCodec, CodecContext, Compound, Tag};

fn sample_codec() -> AttachmentCodec<PlayerQuestState> {
    AttachmentCodec {
        encode: persist::encode_for_codec,
        decode: persist::decode_for_codec,
    }
}

fn sample_sync_codec() -> AttachmentSyncCodec<PlayerQuestState> {
    AttachmentSyncCodec {
        encode: persist::sync_encode_for_codec,
        decode: persist::decode_for_codec,
    }
}

fn one_hot_in(quests: &[QuestDef], qi: usize, kind: ObjKind) -> Vec<Vec<bool>> {
    quests
        .iter()
        .enumerate()
        .map(|(i, q)| q.objectives.iter().map(|o| i == qi && o.kind == kind).collect())
        .collect()
}

fn str_list_of(c: &Compound, key: &str) -> Vec<String> {
    match c.get(&key.into()) {
        Some(Tag::List(items)) => items
            .iter()
            .filter_map(|t| match t {
                Tag::String(s) => Some(s.to_string_lossy()),
                _ => None,
            })
            .collect(),
        other => panic!("expected string list at {key}, got {other:?}"),
    }
}

macro_rules! qdef {
    ($id:expr, $order:expr, $cat:expr, $prio:expr, $pos:expr, $reqs:expr, $target:expr, $kind:expr) => {
        QuestDef {
            id: $id,
            order: $order,
            title: $id,
            desc: "",
            icon: "minecraft:paper",
            category: $cat,
            priority: $prio,
            pos: $pos,
            requires: $reqs,
            objectives: &[ObjectiveDef {
                kind: $kind,
                patterns: &["minecraft:oak_log"],
                count: $target,
                label: "原木",
            }],
            rewards: &[],
        }
    };
}

// ============================================================================
// 1. 用户指定断言：完成 step1 后 completed = 1/3，step2 / step3 解锁，行状态不再「未解锁」
// ============================================================================

#[test]
fn completing_step1_yields_1_of_3_unlocked_step2_3_and_tracking_jumps_to_step2() {
    let qs = engine::quests();
    assert_eq!(qs.len(), 3);

    let mut st = PlayerQuestState::default();
    // 初始：0/3，step2 / step3 未解锁
    assert_eq!(st.done_count(qs.len()), 0);
    assert_eq!(engine::status_in(&st, qs, 1), QuestStatus::Locked);
    assert_eq!(engine::status_in(&st, qs, 2), QuestStatus::Locked);
    assert_eq!(status_badge_text(engine::status_in(&st, qs, 1), false).0, "未解锁");

    // 完成 step1（collect 10 原木）
    let m = one_hot_in(qs, 0, ObjKind::Collect);
    let out = engine::advance_in(&mut st, qs, ObjKind::Collect, 10, &m);
    assert!(out.changed);
    assert_eq!(out.completed_ids, vec!["questcore:collect_logs".to_string()]);

    // 完成数量 1/3
    assert_eq!(st.done_count(qs.len()), 1);
    assert!(st.is_done(0));
    assert_eq!(engine::status_in(&st, qs, 0), QuestStatus::Completed);

    // step2 / step3 已解锁（is_unlocked_in == true，status != Locked，行状态文案 != 未解锁）
    for qi in [1usize, 2usize] {
        assert!(engine::is_unlocked_in(&st, qs, qi), "qi={qi} 应已解锁");
        assert_ne!(engine::status_in(&st, qs, qi), QuestStatus::Locked);
        let tracked = st.tracked_index() == Some(qi);
        let badge = status_badge_text(engine::status_in(&st, qs, qi), tracked).0;
        assert_ne!(badge, "未解锁", "qi={qi} 行状态不应再是未解锁，实际 {badge}");
    }

    // 自动追踪跳到第二步（step2 priority 80 > step3 priority 60）
    assert_eq!(engine::auto_track_in(&st, qs), Some(1));
    assert_eq!(engine::tracked_quest_index(&st), Some(1));
    assert_eq!(st.tracked_id(qs).as_deref(), Some("questcore:mine_stone"));
    assert_eq!(status_badge_text(engine::status_in(&st, qs, 1), true).0, "追踪中");

    // 模拟同步到客户端 + 打开任务屏后的同一份 UI 状态：HUD 与任务屏解析结果一致
    let codec = sample_sync_codec();
    let cx = CodecContext::empty();
    let encoded = (codec.encode)(&st, &cx, true).unwrap().unwrap();
    let client_st = (codec.decode)(&encoded, &cx).unwrap();
    assert_eq!(crate::cache_action_for_tick(true, true), crate::CacheAction::Replace);
    let ui_st = crate::normalize_ui_state(Some(client_st.clone())).unwrap();
    let hud_qi = engine::tracked_quest_index(&ui_st);
    let screen_qi = engine::effective_tracked_index_in(&ui_st, qs);
    assert_eq!(hud_qi, Some(1));
    assert_eq!(hud_qi, screen_qi, "HUD 与任务屏必须追踪同一个任务");
    assert_eq!(ui_st.done_count(qs.len()), 1);
    for qi in [1usize, 2usize] {
        assert_ne!(engine::status_in(&ui_st, qs, qi), QuestStatus::Locked);
    }
}

// ============================================================================
// 2. Bug 根因回归：打开 Screen 时 host.playing()==false 绝不能清缓存；回落 default 才是元凶
// ============================================================================

#[test]
fn opening_quest_screen_does_not_clear_client_cache_like_playing_false_used_to() {
    let qs = engine::quests();
    // 构造真机当时的场景：前两步已完成、追踪第三步（与用户存档 `trk=3, dat=01 00 03 ...` 等价）
    let mut st = PlayerQuestState::default();
    st.mark_done(0);
    st.mark_done(1);
    st.set_tracked(Some(2));

    let cx = CodecContext::empty();
    let sync = sample_sync_codec();
    let payload = (sync.encode)(&st, &cx, false).unwrap().unwrap();
    let synced_client_copy = (sync.decode)(&payload, &cx).unwrap();

    // (A) 新代码决策函数：本地玩家存在时，无论是否 playing、附件本帧是否读到，都绝不清缓存
    for attachment_ok in [true, false] {
        let action = crate::cache_action_for_tick(true, attachment_ok);
        assert_ne!(
            action,
            crate::CacheAction::Clear,
            "打开任务屏（playing=false 但 local_player 存在）时附件可读={attachment_ok} 绝不允许清缓存"
        );
    }
    assert_eq!(crate::cache_action_for_tick(true, false), crate::CacheAction::KeepLastKnown);
    // 只有真正退出世界（local_player == None）才清空
    assert_eq!(crate::cache_action_for_tick(false, false), crate::CacheAction::Clear);
    assert_eq!(crate::cache_action_for_tick(false, true), crate::CacheAction::Clear);

    // (B) 打开任务屏前后的 HUD/任务屏视图完全一致：2/3、第三步进行中，而不是旧的 0/3 + 未解锁
    let hud_before = crate::normalize_ui_state(Some(synced_client_copy.clone())).unwrap();
    let screen_open = crate::normalize_ui_state(Some(synced_client_copy)).unwrap();
    assert_eq!(hud_before, screen_open);
    assert_eq!(screen_open.done_count(qs.len()), 2);
    assert_eq!(engine::status_in(&screen_open, qs, 2), QuestStatus::Active);
    assert_eq!(engine::tracked_quest_index(&screen_open), Some(2));
    assert_ne!(status_badge_text(engine::status_in(&screen_open, qs, 2), true).0, "未解锁");

    // 对照证明：若真的回落 default（旧 Bug 的 st.unwrap_or(default)）就会复现 0/3 与未解锁。
    let buggy_default = crate::normalize_ui_state(Some(PlayerQuestState::default())).unwrap();
    assert_eq!(buggy_default.done_count(qs.len()), 0);
    assert_eq!(engine::status_in(&buggy_default, qs, 1), QuestStatus::Locked);
    assert_eq!(engine::tracked_quest_index(&buggy_default), Some(0));
}

// ============================================================================
// 3. id 规范化：带/不带命名空间前缀都能比较前置、追踪、完成与编解码
// ============================================================================

#[test]
fn ids_with_or_without_namespace_are_equivalent_everywhere() {
    use crate::quest::{same_id, normalize_id};
    assert_eq!(canon_id("collect_logs"), "questcore:collect_logs");
    assert_eq!(canon_id("  QuestCore:Collect_Logs "), "questcore:collect_logs");
    assert!(same_id("collect_logs", "questcore:collect_logs"));
    assert!(same_id("questcore:collect_logs", " collect_logs "));
    assert!(!same_id("mine_stone", "collect_logs"));

    // 自定义任务表：定义 id 不带前缀，requires 有的带前缀有的不带
    static QS: &[QuestDef] = &[
        QuestDef {
            id: "collect_logs",
            order: 10,
            title: "A",
            desc: "",
            icon: "minecraft:oak_log",
            category: "default",
            priority: 0,
            pos: None,
            requires: &[],
            objectives: &[ObjectiveDef { kind: ObjKind::Collect, patterns: &["minecraft:oak_log"], count: 2, label: "原木" }],
            rewards: &[],
        },
        QuestDef {
            id: "questcore:mine_stone",
            order: 20,
            title: "B",
            desc: "",
            icon: "minecraft:stone",
            category: "default",
            priority: 0,
            pos: None,
            requires: &["collect_logs"],
            objectives: &[ObjectiveDef { kind: ObjKind::Break, patterns: &["minecraft:stone"], count: 3, label: "石头" }],
            rewards: &[],
        },
        QuestDef {
            id: "kill_zombies",
            order: 30,
            title: "C",
            desc: "",
            icon: "minecraft:rotten_flesh",
            category: "default",
            priority: 0,
            pos: None,
            requires: &["questcore:collect_logs"],
            objectives: &[ObjectiveDef { kind: ObjKind::Kill, patterns: &["minecraft:zombie"], count: 5, label: "僵尸" }],
            rewards: &[],
        },
    ];

    let mut st = PlayerQuestState::default();
    assert!(!engine::is_unlocked_in(&st, QS, 1));
    assert!(!engine::is_unlocked_in(&st, QS, 2));
    assert_eq!(find_quest(QS, "collect_logs"), find_quest(QS, "questcore:collect_logs"));
    assert_eq!(normalize_id("mine_stone"), "questcore:mine_stone");

    // 完成无前缀的 step1 → 带前缀和省略前缀写法的两个后续任务都必须解锁
    let m = one_hot_in(QS, 0, ObjKind::Collect);
    engine::advance_in(&mut st, QS, ObjKind::Collect, 2, &m);
    assert!(engine::is_unlocked_in(&st, QS, 1), "requires='collect_logs' 对无前缀定义 id 必须匹配");
    assert!(engine::is_unlocked_in(&st, QS, 2), "requires='questcore:collect_logs' 必须匹配无前缀定义 id");
    assert_eq!(st.completed_ids(QS), vec!["questcore:collect_logs".to_string()]);

    // track 用不同写法都能追踪成功
    assert!(engine::track_in(&mut st, QS, "mine_stone").is_ok());
    assert_eq!(st.tracked_id(QS).as_deref(), Some("questcore:mine_stone"));
    assert!(engine::track_in(&mut st, QS, "questcore:kill_zombies").is_ok());
    assert_eq!(st.tracked_id(QS).as_deref(), Some("questcore:kill_zombies"));

    // 构造持久化 Compound 时手填混合写法的 id，解码后仍能按 id 正确还原
    let mixed = Compound::from([
        ("v".into(), Tag::Int(2)),
        ("completed".into(), Tag::List(vec![Tag::String("collect_logs".into())])),
        ("unlocked".into(), Tag::List(vec![])),
        ("tracked_id".into(), Tag::String("kill_zombies".into())),
        ("cur".into(), Tag::List(vec![Tag::compound([
            ("id", Tag::String("questcore:mine_stone".into())),
            ("current", Tag::List(vec![Tag::Int(2)])),
            ("target", Tag::List(vec![Tag::Int(3)])),
        ])])),
    ]);
    let back = persist::from_compound(&mixed, QS).unwrap();
    assert!(back.is_done(0));
    assert!(back.is_done(1) == false);
    assert_eq!(back.current_of(1, 0), 2);
    assert_eq!(back.tracked_id(QS).as_deref(), Some("questcore:kill_zombies"));
}

// ============================================================================
// 4. 真实 AttachmentCodec / AttachmentSyncCodec 编解码往返保留所有字段
// ============================================================================

#[test]
fn attachment_and_sync_codecs_roundtrip_preserve_completed_unlocked_tracked_current_target() {
    let qs = engine::quests();
    let cx = CodecContext::empty();
    let disk_codec = sample_codec();
    let sync_codec = sample_sync_codec();

    let mut st = PlayerQuestState::default();
    st.mark_done(0);
    // step2 挖了 7/16，step3 杀了 3/5；显式追踪 step3（带命名空间）
    st.set_progress_by_id(qs, "mine_stone", vec![7]);
    st.set_progress_by_id(qs, "questcore:kill_zombies", vec![3]);
    assert!(st.set_tracked_id(qs, Some("kill_zombies")));

    let disk_nbt = (disk_codec.encode)(&st, &cx).unwrap().expect("persist Some");
    let sync_init_nbt = (sync_codec.encode)(&st, &cx, true).unwrap().expect("sync initial Some");
    let sync_delta_nbt = (sync_codec.encode)(&st, &cx, false).unwrap().expect("sync delta Some");

    // 持久化与同步 NBT 必须完全一致，且显式包含全部要求的字段
    assert_eq!(disk_nbt, sync_init_nbt, "AttachmentCodec 与 AttachmentSyncCodec 必须共用同一编码");
    assert_eq!(sync_init_nbt, sync_delta_nbt, "initial 与增量同步编码必须一致");
    assert!(matches!(disk_nbt.get(&"completed".into()), Some(Tag::List(_))));
    assert!(matches!(disk_nbt.get(&"unlocked".into()), Some(Tag::List(_))));
    assert!(matches!(disk_nbt.get(&"tracked_id".into()), Some(Tag::String(_))));
    assert!(matches!(disk_nbt.get(&"cur".into()), Some(Tag::List(_))));
    // 顶层聚合 current/target 与当前 tracked 任务（kill_zombies 3/5）一致
    match disk_nbt.get(&"current".into()) {
        Some(Tag::List(items)) => assert_eq!(items.first(), Some(&Tag::Int(3))),
        other => panic!("top-level current missing: {other:?}"),
    }
    match disk_nbt.get(&"target".into()) {
        Some(Tag::List(items)) => assert_eq!(items.first(), Some(&Tag::Int(5))),
        other => panic!("top-level target missing: {other:?}"),
    }

    let completed_list = str_list_of(&disk_nbt, "completed");
    assert_eq!(completed_list, vec!["questcore:collect_logs".to_string()]);
    let unlocked_list = str_list_of(&disk_nbt, "unlocked");
    assert!(unlocked_list.contains(&"questcore:mine_stone".to_string()));
    assert!(unlocked_list.contains(&"questcore:kill_zombies".to_string()));
    assert_eq!(unlocked_list, engine::unlocked_ids(&st, qs));

    // cur 每项含 id / current / target
    let Some(Tag::List(cur_entries)) = disk_nbt.get(&"cur".into()) else { panic!("cur must be list") };
    assert_eq!(cur_entries.len(), 2);
    for e in cur_entries {
        let Tag::Compound(ec) = e else { panic!("cur entry must be compound") };
        assert!(matches!(ec.get(&"id".into()), Some(Tag::String(_))));
        assert!(matches!(ec.get(&"current".into()), Some(Tag::List(_))));
        assert!(matches!(ec.get(&"target".into()), Some(Tag::List(_))));
        let tid = match ec.get(&"id".into()) {
            Some(Tag::String(s)) => s.to_string_lossy(),
            _ => unreachable!(),
        };
        let qi = find_quest(qs, &tid).unwrap();
        let expected_target: Vec<i32> = qs[qi].objectives.iter().map(|o| o.count as i32).collect();
        match ec.get(&"target".into()) {
            Some(Tag::List(items)) => {
                let got: Vec<i32> = items.iter().filter_map(|t| match t { Tag::Int(n) => Some(*n), _ => None }).collect();
                assert_eq!(got, expected_target, "target 应与定义目标一致");
            }
            _ => unreachable!(),
        }
    }

    // 反序列化（持久化与两条同步路径）后所有内存字段一致
    for decoded in [
        (disk_codec.decode)(&disk_nbt, &cx).unwrap(),
        (sync_codec.decode)(&sync_init_nbt, &cx).unwrap(),
        (sync_codec.decode)(&sync_delta_nbt, &cx).unwrap(),
    ] {
        assert_eq!(decoded.completed_ids(qs), st.completed_ids(qs));
        assert_eq!(engine::unlocked_ids(&decoded, qs), engine::unlocked_ids(&st, qs));
        assert_eq!(decoded.tracked_id(qs).as_deref(), Some("questcore:kill_zombies"));
        assert_eq!(decoded.tracked_index(), st.tracked_index());
        assert_eq!(decoded.current_of(1, 0), 7);
        assert_eq!(decoded.current_of(2, 0), 3);
        assert_eq!(decoded, st);
    }

    // 再验证显式追踪 step2 往返不丢 tracked_id（非默认顺序下也正确）
    let mut st2 = st.clone();
    st2.set_tracked(Some(1));
    let nbt2 = (sync_codec.encode)(&st2, &cx, false).unwrap().unwrap();
    let back2 = (sync_codec.decode)(&nbt2, &cx).unwrap();
    assert_eq!(back2.tracked_id(qs).as_deref(), Some("questcore:mine_stone"));

    // 任务数组顺序打乱时，按 id 而非下标还原 completed / tracked / current
    let reordered: Vec<QuestDef> = vec![qs[2].clone(), qs[0].clone(), qs[1].clone()];
    let re_nbt = persist::to_compound(&st2, qs);
    let re_back = persist::from_compound(&re_nbt, &reordered).unwrap();
    assert!(re_back.is_done(1), "重排后索引 1 是 collect_logs，应保持已完成");
    assert!(!re_back.is_done(0));
    assert_eq!(re_back.tracked_id(&reordered).as_deref(), Some("questcore:mine_stone"));
    assert_eq!(re_back.current_of(2, 0), 7, "重排后索引 2 是 mine_stone，进度应 7");
}

// ============================================================================
// 5. 自动追踪只从已解锁未完成任务选；全部完成时自动追踪为 None
// ============================================================================

#[test]
fn auto_track_never_selects_locked_and_is_none_when_all_completed() {
    let qs = engine::quests();
    // 场景 1：初始只有 step1 解锁，即便显式写入了锁定任务 1 或 2 的 tracked，有效追踪也回落 step0
    for bogus_tracked in [2usize, 3usize] {
        let mut st = PlayerQuestState { tracked: bogus_tracked as u16, done: Vec::new(), progress: Vec::new() };
        assert_eq!(engine::auto_track_in(&st, qs), Some(0));
        assert_eq!(engine::tracked_quest_index(&st), Some(0));
        assert!(crate::normalize_ui_state(Some(st.clone())).is_some());
        engine::ensure_valid_tracking_in(&mut st, qs);
        assert_eq!(st.tracked_index(), Some(0));
    }

    // 构造多任务自定义表验证「priority 高的锁定任务绝不能被选中」
    static QS: &[QuestDef] = &[
        QuestDef {
            id: "questcore:low_unlocked",
            order: 10,
            title: "低优已解锁",
            desc: "",
            icon: "minecraft:paper",
            category: "default",
            priority: 10,
            pos: None,
            requires: &[],
            objectives: &[ObjectiveDef { kind: ObjKind::Collect, patterns: &["minecraft:oak_log"], count: 1, label: "原木" }],
            rewards: &[],
        },
        QuestDef {
            id: "questcore:high_locked",
            order: 20,
            title: "高优锁定",
            desc: "",
            icon: "minecraft:paper",
            category: "default",
            priority: 999,
            pos: None,
            requires: &["questcore:second_locked"],
            objectives: &[ObjectiveDef { kind: ObjKind::Collect, patterns: &["minecraft:oak_log"], count: 1, label: "原木" }],
            rewards: &[],
        },
        QuestDef {
            id: "questcore:second_locked",
            order: 30,
            title: "中优锁定",
            desc: "",
            icon: "minecraft:paper",
            category: "default",
            priority: 500,
            pos: None,
            requires: &["questcore:low_unlocked"],
            objectives: &[ObjectiveDef { kind: ObjKind::Collect, patterns: &["minecraft:oak_log"], count: 1, label: "原木" }],
            rewards: &[],
        },
    ];
    let mut st = PlayerQuestState::default();
    assert_eq!(engine::auto_track_in(&st, QS), Some(0), "锁定任务 priority 再高也不能被自动追踪选中");

    // 完成唯一已解锁任务 0 → 2（前置为任务 0，priority 500）解锁；1（前置为任务 2）仍锁定。
    // 尽管锁定任务 1 的 priority=999 更高，自动追踪只能选已解锁的 2。
    let m0 = one_hot_in(QS, 0, ObjKind::Collect);
    engine::advance_in(&mut st, QS, ObjKind::Collect, 1, &m0);
    assert!(engine::is_unlocked_in(&st, QS, 2));
    assert!(!engine::is_unlocked_in(&st, QS, 1));
    assert_eq!(engine::auto_track_in(&st, QS), Some(2));
    assert_eq!(engine::tracked_quest_index(&st), Some(2));
    // 再完成任务 2 → 1 解锁，自动追踪切到 1
    let m2 = one_hot_in(QS, 2, ObjKind::Collect);
    engine::advance_in(&mut st, QS, ObjKind::Collect, 1, &m2);
    assert!(engine::is_unlocked_in(&st, QS, 1));
    assert_eq!(engine::auto_track_in(&st, QS), Some(1));

    // 构造「全部任务都未解锁且未完成」的环状前置表：自动追踪与有效追踪均为 None
    static CYCLE: &[QuestDef] = &[
        QuestDef {
            id: "questcore:a", order: 1, title: "a", desc: "", icon: "minecraft:paper",
            category: "default", priority: 0, pos: None, requires: &["questcore:b"],
            objectives: &[ObjectiveDef { kind: ObjKind::Collect, patterns: &["minecraft:oak_log"], count: 1, label: "" }],
            rewards: &[],
        },
        QuestDef {
            id: "questcore:b", order: 2, title: "b", desc: "", icon: "minecraft:paper",
            category: "default", priority: 0, pos: None, requires: &["questcore:a"],
            objectives: &[ObjectiveDef { kind: ObjKind::Collect, patterns: &["minecraft:oak_log"], count: 1, label: "" }],
            rewards: &[],
        },
    ];
    let empty = PlayerQuestState::default();
    assert_eq!(engine::auto_track_in(&empty, CYCLE), None);
    assert_eq!(engine::effective_tracked_index_in(&empty, CYCLE), None);

    // 全部完成：auto_track_in == None、effective_tracked_index == None、ensure_valid_tracking 把 tracked 清零、HUD 不输出任何行
    let mut all_done = PlayerQuestState::default();
    for qi in 0..qs.len() {
        let kind = qs[qi].objectives[0].kind;
        let m = one_hot_in(qs, qi, kind);
        engine::advance_in(&mut all_done, qs, kind, 999, &m);
    }
    assert_eq!(all_done.done_count(qs.len()), qs.len());
    assert_eq!(engine::auto_track_in(&all_done, qs), None);
    assert_eq!(engine::effective_tracked_index_in(&all_done, qs), None);
    assert_eq!(engine::tracked_quest_index(&all_done), None);
    assert_eq!(all_done.tracked_index(), None, "完成最后一个任务后显式追踪字段也应清空");
    // 即便外部传来残留的非零 tracked，展示层有效追踪仍是 None，任务屏横幅解析为 None
    let mut stale = all_done.clone();
    stale.tracked = 1;
    assert_eq!(engine::tracked_quest_index(&stale), None);
    engine::ensure_valid_tracking_in(&mut stale, qs);
    assert_eq!(stale.tracked, 0);
}

// ============================================================================
// 6. v1 旧存档迁移 + 真实手机存档字节样本
// ============================================================================

#[test]
fn v1_saved_compound_from_real_phone_migrates_without_losing_progress() {
    let qs = engine::quests();
    // 来自手机存档的原始字节：done 位图 word0=3（前两步完成），trk=3（追踪第 3 个任务，未完成所以无 progress 记录）
    let real_v1_bytes: Vec<u8> = vec![1, 0, 3, 0, 0, 0, 0, 0];
    let mut v1_c = Compound::default();
    v1_c.insert("v".into(), Tag::Int(1));
    v1_c.insert("trk".into(), Tag::Int(3));
    v1_c.insert("dat".into(), Tag::ByteArray(real_v1_bytes));

    let migrated = persist::from_compound(&v1_c, qs).expect("v1 migrate ok");
    assert_eq!(migrated.done_count(qs.len()), 2, "真机存档前两步已完成必须保留");
    assert!(migrated.is_done(0) && migrated.is_done(1) && !migrated.is_done(2));
    assert_eq!(migrated.tracked_index(), Some(2), "第 3 步未完成且已解锁，trk=3 合法保留");
    assert_eq!(engine::tracked_quest_index(&migrated), Some(2));

    // 若旧存档 trk 指向已完成任务或锁定任务，迁移时自动修正到已解锁未完成任务
    let blob = persist::encode_bytes(&{
        let mut s = PlayerQuestState::default();
        s.mark_done(0);
        s.mark_done(1);
        s
    });
    let mut stale_v1 = Compound::default();
    stale_v1.insert("v".into(), Tag::Int(1));
    stale_v1.insert("trk".into(), Tag::Int(1)); // 追踪已完成的第 1 步
    stale_v1.insert("dat".into(), Tag::ByteArray(blob));
    let fixed = persist::from_compound(&stale_v1, qs).unwrap();
    assert_eq!(fixed.done_count(qs.len()), 2);
    assert_eq!(engine::tracked_quest_index(&fixed), Some(2), "已完成的追踪目标应自动切到第 3 步");

    // 旧状态升级编码成 v2 后再次解码完全等价
    let v2 = persist::to_compound(&migrated, qs);
    let back = persist::from_compound(&v2, qs).unwrap();
    assert_eq!(back, migrated);
}

// ============================================================================
// 7. 基础推进、奖励、坏字节、分类与排序、节点树布局
// ============================================================================

#[test]
fn sample_quests_well_formed_and_categories_priorities() {
    let qs = engine::quests();
    assert!(qs.len() >= 3);
    for (i, q) in qs.iter().enumerate() {
        assert!(q.id.starts_with("questcore:"), "id 需带命名空间: {}", q.id);
        assert!(q.order > 0);
        assert!(!q.title.is_empty());
        assert!(!q.category.trim().is_empty());
        assert!(!q.objectives.is_empty());
        for o in q.objectives {
            assert!(o.count > 0);
            assert!(!o.patterns.is_empty());
        }
        for r in q.requires {
            let rqi = find_quest(qs, r).expect("前置任务必须存在");
            assert!(qs[rqi].order < q.order || rqi < i, "前置顺序错误: {} -> {}", q.id, r);
        }
    }
    // 至少 3 个不同 category 与 priority
    let cats = engine::categories();
    assert!(cats.len() >= 3, "示例任务至少分 3 个不同 category，实际 {cats:?}");
    let mut pris: Vec<i32> = qs.iter().map(|q| q.priority).collect();
    pris.sort();
    pris.dedup();
    assert!(pris.len() >= 3, "示例任务 priority 应互不相同");

    // category 默认 "default"
    let default_cat_q = qdef!("questcore:x", 1, "", 0, None, &[], 1, ObjKind::Collect);
    assert_eq!(engine::category_of(&default_cat_q), "default");
    assert_eq!(crate::quest::category_label("survival"), "生存");
}

#[test]
fn completion_grants_once_and_rejects_locked_track_and_corrupt_bytes() {
    let qs = engine::quests();
    let mut st = PlayerQuestState::default();
    assert!(engine::track(&mut st, "mine_stone").is_err());
    assert!(engine::track(&mut st, "questcore:not_exist").is_err());
    assert!(!engine::untrack(&mut st));

    let m = one_hot_in(qs, 0, ObjKind::Collect);
    let out1 = engine::advance_in(&mut st, qs, ObjKind::Collect, 4, &m);
    assert!(out1.changed);
    assert_eq!(st.counts_of(0), Some(&[4u32][..]));
    // 未完成任务推进不改变初始有效追踪（仍为 step1）
    assert_eq!(engine::tracked_quest_index(&st), Some(0));
    let out_break = engine::advance_in(&mut st, qs, ObjKind::Break, 5, &one_hot_in(qs, 0, ObjKind::Break));
    assert!(!out_break.changed);

    let out2 = engine::advance_in(&mut st, qs, ObjKind::Collect, 6, &m);
    assert_eq!(out2.completed_ids, vec!["questcore:collect_logs".to_string()]);
    assert_eq!(out2.grants.iter().map(|g| g.xp).sum::<i32>(), 20);
    assert_eq!(st.tracked_index(), Some(1));
    assert!(engine::track(&mut st, "kill_zombies").is_ok());
    assert_eq!(st.tracked_index(), Some(2));

    // 已完成不再推进/发奖
    let out3 = engine::advance_in(&mut st, qs, ObjKind::Collect, 50, &m);
    assert!(!out3.changed && out3.grants.is_empty() && out3.completed_ids.is_empty());

    // v1 字节流截断与恶意超长拒绝
    st.set_progress(1, vec![3]);
    let blob = persist::encode_bytes(&st);
    assert_eq!(persist::decode_bytes(&blob, st.tracked), Some(st.clone()));
    for cut in 0..blob.len() {
        assert!(persist::decode_bytes(&blob[..cut], st.tracked).is_none(), "cut={cut}");
    }
    let mut evil = vec![0x01, 0x40, 0, 0, 0, 0, 0, 0, 0, 0];
    evil.extend_from_slice(&[0u8; 16]);
    assert!(persist::decode_bytes(&evil, 0).is_none());

    let mut dirty = st.clone();
    dirty.tracked = 999;
    dirty.progress.push(crate::state::QuestProgress { quest: 999, counts: vec![1] });
    dirty.done = vec![0xFFFF_FFFF; 10];
    dirty.trim_to(3);
    assert_eq!(dirty.tracked, 0);
    assert!(dirty.progress.iter().all(|p| p.quest < 3));
    assert!(dirty.done.len() <= 1);
}

#[test]
fn list_sorting_unlocked_first_then_priority_desc() {
    static QS: &[QuestDef] = &[
        qdef!("questcore:low_unlocked", 10, "a", 10, None, &[], 5, ObjKind::Collect),
        qdef!("questcore:high_locked", 20, "a", 999, None, &["questcore:top_unlocked"], 5, ObjKind::Collect),
        qdef!("questcore:top_unlocked", 30, "a", 50, None, &[], 5, ObjKind::Collect),
        qdef!("questcore:mid_done", 40, "b", 200, None, &[], 5, ObjKind::Collect),
    ];
    let mut st = PlayerQuestState::default();
    // 标记 mid_done 完成（b 分类，但优先级 200）
    st.mark_done(3);
    // 排序键：未锁定 rank=0，锁定 rank=1
    let mut all: Vec<usize> = (0..QS.len()).collect();
    all.sort_by_key(|&qi| engine::list_sort_key_in(&st, QS, qi));
    // 已解锁/进行中/已完成（3,2,0）全部排在锁定（1）之前；解锁内部 priority 降序 200 > 50 > 10
    assert_eq!(all, vec![3, 2, 0, 1]);
    assert_eq!(engine::categories_in(QS), vec!["a".to_string(), "b".to_string()]);
}

#[test]
fn tree_layout_respects_explicit_pos_depth_columns_edges_and_viewport_culling() {
    static QS: &[QuestDef] = &[
        qdef!("questcore:root", 10, "survival", 100, Some((40, 140)), &[], 5, ObjKind::Collect),
        qdef!("questcore:auto_a", 20, "explore", 80, None, &["questcore:root"], 5, ObjKind::Collect),
        qdef!("questcore:auto_b", 30, "explore", 60, None, &["root"], 5, ObjKind::Collect),
        qdef!("questcore:explicit_b", 40, "explore", 50, Some((300, 40)), &["questcore:auto_a"], 5, ObjKind::Collect),
    ];
    // 全部节点视图：显式 position 原样使用
    let lay_all = layout_tree_in(QS, None);
    assert_eq!(lay_all.nodes.len(), 4);
    let n_root = lay_all.node(0).unwrap();
    assert_eq!((n_root.x, n_root.y), (40.0, 140.0));
    let n_exp = lay_all.node(3).unwrap();
    assert_eq!((n_exp.x, n_exp.y), (300.0, 40.0));

    // 无 position 的节点按前置深度分列：depth(root)=0, depth(auto_a)=1, depth(auto_b)=1, depth(explicit_b)=2
    let n_a = lay_all.node(1).unwrap();
    let n_b = lay_all.node(2).unwrap();
    assert!(n_a.x > n_root.x + NODE_W, "深度 1 应排在深度 0 右侧");
    assert!((n_a.x - n_b.x).abs() < 1.0, "同深度自动节点同列");
    // 自动节点之间不重叠
    let overlap = |a: &crate::tree::TreeNodeGeom, b: &crate::tree::TreeNodeGeom| {
        a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
    };
    for (i, a) in lay_all.nodes.iter().enumerate() {
        for b in lay_all.nodes.iter().skip(i + 1) {
            assert!(!overlap(a, b), "节点 {} 与 {} 重叠", a.qi, b.qi);
        }
    }
    assert!(NODE_H > 0.0);

    // 分类联动：只看 explore 分类 → 只含 1,2,3 三个节点，跨分类前置 root 不在布局里，cross_category 标记正确
    let mut st = PlayerQuestState::default();
    st.mark_done(0);
    let lay_exp = layout_tree_in(QS, Some("explore")).with_status(&st);
    assert_eq!(lay_exp.nodes.len(), 3);
    assert!(lay_exp.node(0).is_none());
    assert!(lay_exp.edges.iter().filter(|e| e.cross_category).all(|e| !e.visible), "含跨分类端点的边在单分类视图不直接连画");
    assert!(lay_exp.edges.iter().any(|e| e.visible && !e.cross_category), "同分类内部前置连线仍应可见");
    let cross_edges: Vec<_> = lay_exp.edges.iter().filter(|e| e.cross_category).collect();
    assert_eq!(cross_edges.len(), 2, "auto_a 与 auto_b 的前置 root 属于跨分类前置");
    assert!(cross_edges.iter().all(|e| e.satisfied), "前置 root 已完成 → 前置满足高亮");

    // 视口裁剪：把视口放在极远位置看不到任何节点；放在 root 位置能看到 root
    let none_vis = lay_all.visible_nodes((0.0, 0.0), 1.0, [0.0, 0.0], [5000.0, 5000.0, 100.0, 100.0]);
    assert!(none_vis.is_empty());
    let root_vis = lay_all.visible_nodes((0.0, 0.0), 1.0, [0.0, 0.0], [0.0, 100.0, 200.0, 120.0]);
    assert_eq!(root_vis.len(), 1);
    assert_eq!(root_vis[0].qi, 0);
}
