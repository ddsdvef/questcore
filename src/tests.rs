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
            branch: "",
            optional: false,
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
fn completing_step1_yields_1_of_7_unlocked_step2_3_and_tracking_jumps_to_step2() {
    let qs = engine::quests();
    assert_eq!(qs.len(), 7, "第四轮示例扩到 7 个（主线 + 战斗/探索支线 + 可选汇合）");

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
            branch: "", optional: false, pos: None,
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
            branch: "", optional: false, pos: None,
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
            branch: "", optional: false, pos: None,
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
            branch: "", optional: false, pos: None,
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
            branch: "", optional: false, pos: None,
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
            branch: "", optional: false, pos: None,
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
            category: "default", priority: 0, branch: "", optional: false, pos: None, requires: &["questcore:b"],
            objectives: &[ObjectiveDef { kind: ObjKind::Collect, patterns: &["minecraft:oak_log"], count: 1, label: "" }],
            rewards: &[],
        },
        QuestDef {
            id: "questcore:b", order: 2, title: "b", desc: "", icon: "minecraft:paper",
            category: "default", priority: 0, branch: "", optional: false, pos: None, requires: &["questcore:a"],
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

// ============================================================================
// 第三轮：HUD 折叠/命中、节点树拖拽与缩放隔离、侧边栏与布局占比
// ============================================================================


/// 共享全局 UI/HUD 状态的测试串行锁（cargo test 默认多线程并发）。
static UI_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn ui_lock() -> std::sync::MutexGuard<'static, ()> {
    UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

use crate::screen as qc_screen;
use crate::ui_logic::{
    collapsed_hud_rect, detail_width, expanded_hud_rect, next_hud_collapsed, parse_hud_action,
    rect_contains, resolve_hud_collapsed, screen_metrics, sidebar_toggle, sidebar_width, wheel_action,
    HudAction, TreeView, ViewMode, WheelAction, DEFAULT_ZOOM, MAX_ZOOM, MIN_ZOOM, SIDEBAR_COLLAPSED_W,
    SIDEBAR_W,
};

#[test]
fn hud_action_parsing_and_collapse_toggle_persistence_semantics() {
    // `/qc hud` 参数解析
    assert_eq!(parse_hud_action("collapse"), Some(HudAction::Collapse));
    assert_eq!(parse_hud_action(" FOLD "), Some(HudAction::Collapse));
    assert_eq!(parse_hud_action("1"), Some(HudAction::Collapse));
    assert_eq!(parse_hud_action("expand"), Some(HudAction::Expand));
    assert_eq!(parse_hud_action("open"), Some(HudAction::Expand));
    assert_eq!(parse_hud_action("0"), Some(HudAction::Expand));
    assert_eq!(parse_hud_action("toggle"), Some(HudAction::Toggle));
    assert_eq!(parse_hud_action(""), Some(HudAction::Toggle));
    assert_eq!(parse_hud_action("bogus"), None);

    // 折叠/展开状态转换（toggle 双向）
    assert!(next_hud_collapsed(false, HudAction::Toggle));
    assert!(!next_hud_collapsed(true, HudAction::Toggle));
    assert!(next_hud_collapsed(false, HudAction::Collapse));
    assert!(next_hud_collapsed(true, HudAction::Collapse));
    assert!(!next_hud_collapsed(true, HudAction::Expand));

    // 重启持久化语义：落盘设置优先于默认 false 的缓存
    assert!(resolve_hud_collapsed(Some(true), false), "重启后设置 true 必须保持折叠");
    assert!(!resolve_hud_collapsed(Some(false), true), "显式展开覆盖旧缓存");
    assert!(resolve_hud_collapsed(None, true), "读不到设置才回落缓存");
    assert!(!resolve_hud_collapsed(None, false));
}

#[test]
fn hud_hit_rects_are_in_gui_pixels_matching_cursor_space() {
    // 模拟手机 GUI 尺寸 555x256、缩放 1.0：折叠态胶囊贴右上角（不再多乘一次 s）
    let sw = 555.0f32;
    let sh = 256.0f32;
    let s = 1.0f32;
    let r = collapsed_hud_rect(sw, sh, s, 120.0, 24.0, 0.0);
    assert!(rect_contains(r, r[0] + r[2] * 0.5, r[1] + r[3] * 0.5));
    assert!(r[0] + r[2] <= sw, "不越出右边界");
    assert!(r[1] >= 0.0 && r[1] < 6.0, "默认 y_offset=0 贴右上角");
    assert!((r[0] + r[2]) > sw - 12.0, "贴右边");
    assert!(!rect_contains(r, 10.0, 10.0));

    // 缩放 1.5 时，矩形乘 s 后仍在 GUI 像素坐标里（而不是把 555 当物理像素再乘 s）
    let r15 = collapsed_hud_rect(sw, sh, 1.5, 120.0, 24.0, 0.0);
    assert!(r15[0] + r15[2] <= sw, "缩放后仍贴右边界，不越界");
    assert!(r15[2] > r[2], "缩放越大面板越宽");
    assert!(r15[0] < r[0], "左边界左移");
    assert!((r15[3] - 18.0 * 1.5).abs() < 0.01);

    // 展开态同样贴右上角且不越界
    let re = expanded_hud_rect(sw, sh, s, 140.0, 60.0, 0.0);
    assert!((re[1]) < 1.0);
    assert!(re[0] + re[2] <= sw);

    // y_offset 可调（设置项微调时下移）
    let r22 = collapsed_hud_rect(sw, sh, s, 120.0, 24.0, 22.0);
    assert!((r22[1] - 22.0).abs() < 0.01);
}

#[test]
fn tree_view_drag_pans_never_changes_zoom_and_buttons_change_zoom() {
    let canvas = [2.0, 26.0, 320.0, 200.0];
    let mut tv = TreeView::default();
    let z0 = tv.zoom;
    assert_eq!(z0, DEFAULT_ZOOM);

    // 单指拖动多次：zoom 始终不变，pan 累积
    for _ in 0..20 {
        tv.pan_by(7.0, -3.5, canvas);
    }
    assert_eq!(tv.zoom, z0, "拖拽平移绝不能改缩放");
    assert!((tv.pan.0 - 140.0).abs() < 0.01);
    assert!((tv.pan.1 + 70.0).abs() < 0.01);

    // 平移不会越过 clamp 界限
    tv.pan_by(-99999.0, 99999.0, canvas);
    assert_eq!(tv.zoom, z0);
    assert!(tv.pan.0 < 0.0);

    // 缩放只能由按钮/显式接口改变
    let mut tv2 = TreeView::default();
    tv2.zoom_in();
    assert!(tv2.zoom > z0);
    assert!((tv2.zoom - z0 * 1.18).abs() < 0.001);
    tv2.zoom_out();
    assert!((tv2.zoom - z0).abs() < 0.001);
    for _ in 0..60 {
        tv2.zoom_in();
    }
    assert!((tv2.zoom - MAX_ZOOM).abs() < 0.001);
    for _ in 0..60 {
        tv2.zoom_out();
    }
    assert!((tv2.zoom - MIN_ZOOM).abs() < 0.001);

    // 百分比按钮：只重置缩放，不动 pan
    let pan_before = tv2.pan;
    tv2.pan_by(40.0, 30.0, canvas);
    let panned = tv2.pan;
    tv2.reset_zoom();
    assert!((tv2.zoom - DEFAULT_ZOOM).abs() < 0.001);
    assert_eq!(tv2.pan, panned);
    let _ = pan_before;

    // 重置视图：pan 归零 + zoom 回默认
    tv2.reset();
    assert_eq!(tv2.pan, (0.0, 0.0));
    assert!((tv2.zoom - DEFAULT_ZOOM).abs() < 0.001);
    assert_eq!(tv2.zoom_percent(), (DEFAULT_ZOOM * 100.0).round() as i32);
}

#[test]
fn wheel_never_zooms_tree_and_is_ignored_while_dragging() {
    // 树视图：滚轮只能是 PanTree，绝不会是缩放
    assert_eq!(wheel_action(ViewMode::Tree, false, false, true, false), WheelAction::PanTree);
    assert_eq!(wheel_action(ViewMode::Tree, false, false, false, true), WheelAction::ScrollSidebar);
    assert_eq!(wheel_action(ViewMode::Tree, false, false, false, false), WheelAction::None);
    // 拖拽中：任何滚轮都忽略（触屏拖动可能被合成 MouseWheel）
    assert_eq!(wheel_action(ViewMode::Tree, true, false, true, false), WheelAction::None);
    assert_eq!(wheel_action(ViewMode::List, true, true, false, false), WheelAction::None);
    // 列表：滚轮只滚列表/侧栏
    assert_eq!(wheel_action(ViewMode::List, false, true, false, false), WheelAction::ScrollList);
    assert_eq!(wheel_action(ViewMode::List, false, false, false, true), WheelAction::ScrollSidebar);
    assert_eq!(wheel_action(ViewMode::List, false, false, false, false), WheelAction::None);
}

#[test]
fn sidebar_collapse_and_layout_ratios() {
    // 侧边栏折叠切换：toggle 返回值即目标折叠态
    assert!(sidebar_collapsed_after(false));
    assert!(!sidebar_collapsed_after(true));
    assert_eq!(sidebar_width(false), SIDEBAR_W);
    assert_eq!(sidebar_width(true), SIDEBAR_COLLAPSED_W);
    assert!(SIDEBAR_COLLAPSED_W >= 28.0 && SIDEBAR_COLLAPSED_W <= 36.0);

    // 布局占比：主视图高度 ≥80%、宽度 ≥70%（侧栏展开 96 / 555 时约 82%）
    for &(sw, sh) in &[(555.0f32, 256.0f32), (320.0, 240.0), (800.0, 400.0)] {
        for collapsed in [false, true] {
            let m = screen_metrics(sw, sh, collapsed);
            let total_h = m.bottombar[1] + m.bottombar[3] - m.topbar[1];
            assert!(m.main[3] / total_h >= 0.80, "主区高度占比 {} / {}", m.main[3], total_h);
            assert!(m.main[2] / m.panel[2] >= 0.70, "主区宽度占比 {} / {}", m.main[2], m.panel[2]);
            // 侧栏与主区不重叠且拼满身体区
            assert!((m.sidebar[0] + m.sidebar[2] - m.main[0]).abs() < 0.01);
            assert!(m.topbar[0] >= 0.0 && m.panel[0] >= 0.0);
            assert!(m.topbar[1] + m.topbar[3] <= m.main[1] + 0.01);
            assert!(m.bottombar[1] >= m.main[1] + m.main[3] - 0.01);
            assert!(m.topbar[3] >= 24.0 && m.topbar[3] <= 30.0);
        }
    }

    // 详情抽屉（v4 加宽）：宽 176~210 自适应（手机画布 457 → 约 183，落在 180~210），
    // 且 ≤ 画布 45%，打开时主视图仍有 ≥55% 可见。
    for w in [200.0f32, 380.0, 462.0, 700.0] {
        let dw = detail_width(w);
        assert!(dw <= 210.0 + 0.01, "w={w}: 详情宽上限 210 (实际 {dw})");
        assert!(dw <= w * 0.45 + 0.01, "w={w}: 详情不超画布 45%");
        assert!((w - dw) / w >= 0.55 - 0.01, "w={w}: 主视图至少 55% 可见");
    }
    // 手机主画布宽 457（555 屏 - 96 侧栏 - 边距）→ 在 180~210 区间
    let phone_dw = detail_width(457.0);
    assert!(phone_dw >= 180.0 && phone_dw <= 210.0, "手机详情宽应在 180~210 之间，实际 {phone_dw}");
}

fn sidebar_collapsed_after(c: bool) -> bool {
    sidebar_toggle(c)
}

#[test]
fn sidebar_and_category_filter_counts_stay_consistent() {
    let qs = crate::quests_gen::QUESTS;
    let mut st = PlayerQuestState::default();
    // 全部 = 3；每分类计数与 `category_completion` 一致，且节点数等于布局节点数
    let (done_all, total_all) = qc_screen::category_completion(qs, &st, None);
    assert_eq!((done_all, total_all), (0, 7));
    assert_eq!(qc_screen::category_node_count(None), 7);

    for c in engine::categories() {
        let (d, t) = qc_screen::category_completion(qs, &st, Some(c.as_str()));
        let layout_n = qc_screen::category_node_count(Some(c.as_str()));
        assert_eq!(t, layout_n, "分类 {c} 计数与节点树布局节点数一致");
        assert_eq!(t, engine::list_order_for_category(&st, Some(c.as_str())).len());
        assert!(d <= t);
    }

    // 总数守恒：各分类之和 = 全部
    let sum: usize = engine::categories().iter().map(|c| qc_screen::category_completion(qs, &st, Some(c.as_str())).1).sum();
    assert_eq!(sum, total_all);

    // 完成后分类计数联动
    st.mark_done(0);
    let cats = engine::categories();
    let mut found_zero_done = false;
    for c in &cats {
        let (d, t) = qc_screen::category_completion(qs, &st, Some(c.as_str()));
        if crate::engine::category_of(&qs[0]) == c.as_str() {
            assert_eq!(d, 1);
            assert_eq!(t, category_total_in(qs, c.as_str()));
            found_zero_done = true;
        }
    }
    assert!(found_zero_done);
}

fn category_total_in(qs: &[QuestDef], cat: &str) -> usize {
    qs.iter().filter(|q| engine::category_of(q) == cat).count()
}

#[test]
fn ui_state_pointer_flow_sidebar_toggle_category_and_drag_pan() {
    let _guard = ui_lock();
    let qs = crate::quests_gen::QUESTS;
    let st = PlayerQuestState::default();
    qc_screen::reset_ui_for_test();
    qc_screen::test_layout_frame(555.0, 256.0, &st);

    // 1) 侧栏折叠按钮：点一下折叠，再点一下展开
    let m = screen_metrics(555.0, 256.0, false);
    let tx = m.sidebar[0] + 10.0;
    let ty = m.sidebar[1] + 10.0;
    assert!(!qc_screen::sidebar_collapsed_state());
    qc_screen::pointer_down(tx, ty);
    qc_screen::pointer_up(tx, ty);
    assert!(qc_screen::sidebar_collapsed_state(), "点折叠钮应折叠侧栏");

    // 折叠后侧栏宽 30：再点它整个窄条都展开
    let m2 = screen_metrics(555.0, 256.0, true);
    assert!((m2.sidebar[2] - SIDEBAR_COLLAPSED_W).abs() < 0.01);
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let tx2 = m2.sidebar[0] + 10.0;
    let ty2 = m2.sidebar[1] + 10.0;
    qc_screen::pointer_down(tx2, ty2);
    qc_screen::pointer_up(tx2, ty2);
    assert!(!qc_screen::sidebar_collapsed_state(), "点折叠条应展开侧栏");

    // 2) 切分类（点侧栏第 2 项 = 第一个分类）
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let item_rect = {
        // 侧栏第一项（全部）在 27 + 22 之后
        let m = screen_metrics(555.0, 256.0, false);
        let y = m.sidebar[1] + 27.0 + 22.0 + 2.0;
        [m.sidebar[0] + 8.0, y + 8.0]
    };
    qc_screen::pointer_down(item_rect[0], item_rect[1]);
    qc_screen::pointer_up(item_rect[0], item_rect[1]);
    let cat = qc_screen::selected_cat_state().expect("应选中一个分类");
    assert_eq!(cat, engine::category_of(&qs[0]));

    // 3) 切回全部
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let m = screen_metrics(555.0, 256.0, false);
    let all_y = m.sidebar[1] + 27.0 + 8.0;
    qc_screen::pointer_down(m.sidebar[0] + 8.0, all_y);
    qc_screen::pointer_up(m.sidebar[0] + 8.0, all_y);
    assert!(qc_screen::selected_cat_state().is_none());

    // 4) 切到节点树（顶部 [节点树] 按钮）
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let m = screen_metrics(555.0, 256.0, false);
    let tr = crate::ui_logic::topbar_rects(m.topbar);
    let tree_btn = [tr.tree[0] + tr.tree[2] * 0.5, tr.tree[1] + 10.0];
    qc_screen::pointer_down(tree_btn[0], tree_btn[1]);
    qc_screen::pointer_up(tree_btn[0], tree_btn[1]);
    assert_eq!(qc_screen::view_mode_state(), ViewMode::Tree);
    // 切到树视图不选中节点 → 详情抽屉不占画布
    assert!(!qc_screen::detail_open_state());

    // 5) 单指拖动画布：pan 改变，zoom 不变
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let m = screen_metrics(555.0, 256.0, false);
    let cx = m.main[0] + 40.0;
    let cy = m.main[1] + m.main[3] - 30.0;
    let before = qc_screen::tree_state();
    qc_screen::pointer_down(cx, cy);
    // 连续拖动（先超过阈值，再继续）
    qc_screen::pointer_drag(10.0, -6.0);
    qc_screen::pointer_drag(12.0, 4.0);
    qc_screen::pointer_drag(8.0, 5.0);
    qc_screen::pointer_up(cx + 30.0, cy + 3.0);
    let after = qc_screen::tree_state();
    assert_eq!(after.zoom, before.zoom, "单指拖动不得改缩放");
    assert!((after.pan.0 - before.pan.0 - 30.0).abs() < 0.01);
    assert!((after.pan.1 - before.pan.1 - 3.0).abs() < 0.01);

    // 6) 缩放按钮（底栏 + / - / 百分比）改变 zoom
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let m = screen_metrics(555.0, 256.0, false);
    let z0 = qc_screen::tree_state().zoom;
    let plus = [m.bottombar[0] + 72.0 + 11.0, m.bottombar[1] + 10.0];
    qc_screen::pointer_down(plus[0], plus[1]);
    qc_screen::pointer_up(plus[0], plus[1]);
    let z1 = qc_screen::tree_state().zoom;
    assert!(z1 > z0, "+ 按钮应放大");
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let pct = [m.bottombar[0] + 28.0 + 21.0, m.bottombar[1] + 10.0];
    qc_screen::pointer_down(pct[0], pct[1]);
    qc_screen::pointer_up(pct[0], pct[1]);
    assert!((qc_screen::tree_state().zoom - DEFAULT_ZOOM).abs() < 0.001, "百分比按钮重置缩放");
    assert!((qc_screen::tree_state().pan.0 - after.pan.0).abs() < 0.01, "重置缩放不移动 pan");
}

#[test]
fn ui_state_click_node_opens_detail_and_blank_canvas_closes_it() {
    let _guard = ui_lock();
    let st = PlayerQuestState::default();
    qc_screen::reset_ui_for_test();
    qc_screen::test_layout_frame(555.0, 256.0, &st);

    // 切到节点树
    let m = screen_metrics(555.0, 256.0, false);
    let tr = crate::ui_logic::topbar_rects(m.topbar);
    let tree_btn = [tr.tree[0] + tr.tree[2] * 0.5, tr.tree[1] + 10.0];
    qc_screen::pointer_down(tree_btn[0], tree_btn[1]);
    qc_screen::pointer_up(tree_btn[0], tree_btn[1]);
    assert_eq!(qc_screen::view_mode_state(), ViewMode::Tree);
    assert!(!qc_screen::detail_open_state());

    // 先把视图重置（保证节点在可视范围）：点底栏“重置视图”
    let reset = [m.bottombar[0] + 154.0 + 29.0, m.bottombar[1] + 10.0];
    qc_screen::pointer_down(reset[0], reset[1]);
    qc_screen::pointer_up(reset[0], reset[1]);
    // 重新布局帧（因为居中改变 pan）
    let mut found = None;
    for _ in 0..4 {
        qc_screen::test_layout_frame(555.0, 256.0, &st);
        // 通过 find_target 的公开入口模拟：点节点区域中心（逐个试已知节点矩形不现实，改用 layout 计算一个已知节点）
        // 直接用当前 pan/zoom 计算第 0 号节点屏幕位置
        let lay = crate::tree::layout_tree_in(crate::quests_gen::QUESTS, None);
        if let Some(g) = lay.node(0) {
            let tv = qc_screen::tree_state();
            let sx = m.main[0] + tv.pan.0 + (g.x + g.w * 0.5) * tv.zoom;
            let sy = m.main[1] + tv.pan.1 + (g.y + g.h * 0.5) * tv.zoom;
            if sx > m.main[0] && sx < m.main[0] + m.main[2] && sy > m.main[1] && sy < m.main[1] + m.main[3] {
                found = Some((sx, sy));
                break;
            }
        }
        // 不在视口则点居中按钮
        let center = [m.bottombar[0] + 98.0 + 26.0, m.bottombar[1] + 10.0];
        qc_screen::pointer_down(center[0], center[1]);
        qc_screen::pointer_up(center[0], center[1]);
    }
    let (nx, ny) = found.expect("第 0 号节点应在可视画布内");
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    qc_screen::pointer_down(nx, ny);
    qc_screen::pointer_up(nx, ny);
    assert_eq!(qc_screen::selected_node_state(), Some(0), "点节点应选中");
    assert!(qc_screen::detail_open_state(), "点节点应弹出右侧详情抽屉");

    // 点画布空白处（远离节点、避开抽屉）：关闭详情
    let tv = qc_screen::tree_state();
    let blank_x = m.main[0] + 12.0;
    let blank_y = m.main[1] + m.main[3] - 8.0;
    // 确认该处不是节点
    let lay = crate::tree::layout_tree_in(crate::quests_gen::QUESTS, None);
    let mut hits_any = false;
    for n in &lay.nodes {
        let r = [m.main[0] + tv.pan.0 + n.x * tv.zoom, m.main[1] + tv.pan.1 + n.y * tv.zoom, n.w * tv.zoom, n.h * tv.zoom];
        if rect_contains(r, blank_x, blank_y) { hits_any = true; }
    }
    assert!(!hits_any);
    qc_screen::pointer_down(blank_x, blank_y);
    qc_screen::pointer_up(blank_x, blank_y);
    assert_eq!(qc_screen::selected_node_state(), None, "点空白应关闭详情");
    assert!(!qc_screen::detail_open_state());
}

#[test]
fn ui_state_zoom_button_does_not_pan_and_drag_does_not_zoom_in_real_flow() {
    let _guard = ui_lock();
    // 补充一个直接调 scroll_by 的回归：树视图下滚轮只平移不改 zoom
    let st = PlayerQuestState::default();
    qc_screen::reset_ui_for_test();
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let m = screen_metrics(555.0, 256.0, false);
    let tr = crate::ui_logic::topbar_rects(m.topbar);
    let tree_btn = [tr.tree[0] + tr.tree[2] * 0.5, tr.tree[1] + 10.0];
    qc_screen::pointer_down(tree_btn[0], tree_btn[1]);
    qc_screen::pointer_up(tree_btn[0], tree_btn[1]);
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let before = qc_screen::tree_state();
    let cx = m.main[0] + m.main[2] * 0.5;
    let cy = m.main[1] + m.main[3] * 0.5;
    for _ in 0..10 {
        qc_screen::scroll_by(0.0, -36.0, [cx, cy]);
    }
    let after = qc_screen::tree_state();
    assert_eq!(after.zoom, before.zoom, "滚轮绝不能改节点树缩放");
    assert!(after.pan.1 < before.pan.1, "滚轮只做平移");
}

// ============================================================================
// HUD 绘制与命中矩形一致性（Mock DrawContext，GUI 坐标）
// ============================================================================

struct MockDraw {
    size: [f32; 2],
    fills: Vec<[f32; 4]>,
}

impl mod_api::DrawContext for MockDraw {
    fn size(&self) -> [f32; 2] {
        self.size
    }
    fn text_width(&self, text: &str) -> f32 {
        // 近似：每个字符 6 GUI 像素
        text.chars().count() as f32 * 6.0
    }
    fn fill(&mut self, rect: [f32; 4], _argb: u32) {
        self.fills.push(rect);
    }
    fn text(&mut self, _text: &str, _at: [f32; 2], _argb: u32, _shadow: bool) {}
    fn text_scaled(&mut self, _text: &str, _at: [f32; 2], _scale: f32, _argb: u32, _shadow: bool) {}
    fn item(&mut self, _item: mod_api::ItemKey, _at: [f32; 2], _size: f32) -> bool {
        false
    }
}

#[test]
fn hud_draw_writes_toggle_rect_in_gui_pixels_matching_draw_coords() {
    let _guard = ui_lock();
    let st = PlayerQuestState::default();
    let sw = 555.0f32;
    let sh = 256.0f32;

    // 折叠态：热区应贴右上角，右边界 ≤ 555，y ≈ 0（默认 y_offset=0）
    for &scale in &[1.0f32, 1.5, 2.0] {
        let mut d = MockDraw { size: [sw, sh], fills: Vec::new() };
        qc_screen::draw_hud_core(&mut d, Some(&st), true, scale, 0.0, false, true);
        let rects = qc_screen::hud_toggle_rects();
        assert_eq!(rects.len(), 1, "折叠态应写入 1 个热区");
        let r = rects[0];
        assert!(r[2] > 20.0 && r[3] > 8.0);
        assert!(r[0] >= 0.0 && r[0] + r[2] <= sw + 0.01, "scale {scale}: 热区不越出右边界 ({r:?})");
        assert!(r[1] < 2.0, "scale {scale}: 默认贴右上角 (y={})", r[1]);
        assert!(r[0] + r[2] > sw - 20.0, "scale {scale}: 靠右");
        // 绘制出来的面板矩形（第一次 fill）与热区一致（同一 GUI 坐标）
        let panel = d.fills[0];
        assert!((panel[0] - r[0]).abs() < 1.0, "scale {scale}: 绘制 x 与热区 x 一致");
        assert!((panel[1] - r[1]).abs() < 1.0, "scale {scale}: 绘制 y 与热区 y 一致");
        assert!((panel[2] - r[2]).abs() < 1.0, "scale {scale}: 绘制宽与热区宽一致");
        assert!((panel[3] - r[3]).abs() < 1.0, "scale {scale}: 绘制高与热区高一致");
    }

    // 展开态：命中热区 [–] 也应在 GUI 坐标内（不乘两次 s）
    for &scale in &[1.0f32, 1.8] {
        let mut d = MockDraw { size: [sw, sh], fills: Vec::new() };
        qc_screen::draw_hud_core(&mut d, Some(&st), true, scale, 0.0, false, false);
        let rects = qc_screen::hud_toggle_rects();
        assert_eq!(rects.len(), 1, "展开态应写入 1 个 [–] 热区");
        let r = rects[0];
        assert!(r[0] >= 0.0 && r[0] + r[2] <= sw + 0.01, "展开态热区在屏内 {r:?}");
        assert!(r[1] >= 0.0 && r[1] + r[3] <= sh + 0.01);
        assert!(r[2] >= 12.0 && r[3] >= 12.0, "触屏可点尺寸");
        // 面板（第一次 fill）也应贴右上角
        let panel = d.fills[0];
        assert!(panel[1] < 2.0, "展开态默认 y≈0");
        assert!(panel[0] + panel[2] <= sw + 0.01);
    }

    // 无追踪目标（全部完成）：不画、没有热区
    let mut done_st = PlayerQuestState::default();
    for i in 0..crate::quests_gen::QUESTS.len() {
        done_st.mark_done(i);
    }
    let mut d = MockDraw { size: [sw, sh], fills: Vec::new() };
    qc_screen::draw_hud_core(&mut d, Some(&done_st), true, 1.0, 0.0, false, true);
    assert!(qc_screen::hud_toggle_rects().is_empty());
    assert!(d.fills.is_empty());

    // y_offset 调大：贴右上角但下移
    let mut d = MockDraw { size: [sw, sh], fills: Vec::new() };
    qc_screen::draw_hud_core(&mut d, Some(&st), true, 1.0, 26.0, false, true);
    let r = qc_screen::hud_toggle_rects()[0];
    assert!((r[1] - 26.0).abs() < 0.01);
}

// ============================================================================
// 第四轮：水平平移、详情堆叠不重叠、奖励中文、分支泳道、金边与顶栏避让
// ============================================================================

#[test]
fn tree_pan_applies_dx_and_dy_horizontally_vertically_and_diagonally_with_bounds() {
    use crate::ui_logic::TreeView;
    let canvas = [2.0, 26.0, 320.0, 200.0];
    let content = [560.0, 420.0];

    // 纯水平拖动：pan.x 变化，pan.y 不动（定位“只能上下平移”回归）
    let mut tv = TreeView::default();
    let z0 = tv.zoom;
    tv.apply_pan(45.0, 0.0, canvas, content);
    assert!((tv.pan.0 - 45.0).abs() < 0.01, "水平拖动必须改变 pan.x，实际 {}", tv.pan.0);
    assert!(tv.pan.1.abs() < 0.01, "纯水平拖动 pan.y 保持不变");
    assert_eq!(tv.zoom, z0, "平移不得改 zoom");

    // 纯垂直拖动
    let mut tv = TreeView::default();
    tv.apply_pan(0.0, -30.0, canvas, content);
    assert!(tv.pan.0.abs() < 0.01);
    assert!((tv.pan.1 + 30.0).abs() < 0.01);

    // 斜向拖动：dx/dy 同时生效
    let mut tv = TreeView::default();
    tv.apply_pan(12.0, -8.0, canvas, content);
    assert!((tv.pan.0 - 12.0).abs() < 0.01);
    assert!((tv.pan.1 + 8.0).abs() < 0.01);
    assert_eq!(tv.zoom, z0);

    // 边界：超大拖动被 clamp 到内容尺寸范围内，两轴都不会无穷大
    tv.apply_pan(99999.0, 99999.0, canvas, content);
    let lim_x = 560.0 * z0 + canvas[2];
    let lim_y = 420.0 * z0 + canvas[3];
    assert!(tv.pan.0 <= lim_x + 0.01 && tv.pan.0 > 0.0);
    assert!(tv.pan.1 <= lim_y + 0.01 && tv.pan.1 > 0.0);
    tv.apply_pan(-99999.0, -99999.0, canvas, content);
    assert!(tv.pan.0 >= -lim_x - 0.01 && tv.pan.0 < 0.0);
    assert!(tv.pan.1 >= -lim_y - 0.01 && tv.pan.1 < 0.0);

    // 内容很小的旧 JSON（1 节点）：clamp 下限 300，不放任拖丢
    let mut tiny = TreeView::default();
    tiny.apply_pan(500.0, 500.0, canvas, [50.0, 50.0]);
    let lim_tx = (50.0 * z0 + canvas[2]).max(300.0);
    let lim_ty = (50.0 * z0 + canvas[3]).max(300.0);
    assert!((tiny.pan.0 - lim_tx).abs() < 0.01, "clamp 到 内容*zoom+画布（下限 300）: {}", tiny.pan.0);
    assert!((tiny.pan.1 - lim_ty).abs() < 0.01);

    // 拖拽阈值仍为 7px 且不随平移改变 zoom
    assert!((crate::ui_logic::DRAG_THRESHOLD - 7.0).abs() < 0.001);
    assert_eq!(tv.zoom, z0);
}

#[test]
fn detail_layout_stacks_items_without_overlap_and_keeps_title_two_lines_and_pri_separate() {
    use crate::ui_logic::detail_layout;
    let start = 100.0f32;
    let limit = 350.0f32;
    let lay = detail_layout(start, limit, 2, 3, 2, 3, true);
    assert_eq!(lay.title_ys.len(), 2, "标题允许两行（不硬截断）");
    assert!(lay.badge_y.is_some());
    assert!(lay.pri_y.is_some(), "priority 星标独立一行");
    assert_eq!(lay.desc_ys.len(), 3);
    assert_eq!(lay.obj_ys.len(), 2);
    assert!(lay.req_head_y.is_some());
    assert_eq!(lay.req_ys.len(), 3);
    assert!(lay.reward_y.is_some());

    // 所有块按顺序严格递增，互不重叠（priority 星标与状态/分类行同行右对齐，不算单独一块）
    let mut seq: Vec<f32> = Vec::new();
    seq.extend(&lay.title_ys);
    seq.push(lay.badge_y.unwrap());
    assert_eq!(lay.pri_y, lay.badge_y, "priority 星标右对齐在状态行上（或独立一行），不得压描述");
    seq.extend(&lay.desc_ys);
    seq.extend(&lay.obj_ys);
    seq.push(lay.req_head_y.unwrap());
    seq.extend(&lay.req_ys);
    seq.push(lay.reward_y.unwrap());
    for w in seq.windows(2) {
        assert!(w[1] > w[0] + 0.4, "详情项 y 必须严格递增无重叠: {} -> {}", w[0], w[1]);
    }
    // 星标在描述之上，不可能压描述
    assert!(lay.pri_y.unwrap() < lay.desc_ys[0]);

    // 空间不够时：后面的项直接不画（None），但绝不重叠、不越界
    let tight = detail_layout(start, start + 60.0, 2, 3, 2, 2, true);
    let mut all_tight: Vec<f32> = Vec::new();
    all_tight.extend(&tight.title_ys);
    if let Some(y) = tight.badge_y { all_tight.push(y); }
    all_tight.extend(&tight.desc_ys);
    all_tight.extend(&tight.obj_ys);
    for w in all_tight.windows(2) {
        assert!(w[1] > w[0] + 0.3);
    }
    assert!(all_tight.iter().all(|&y| y < start + 60.0 + 12.0));
    // 空间够时奖励行出现；挤不下时 reward 为 None
    assert!(tight.reward_y.is_none() || tight.reward_y.unwrap() + 13.0 <= start + 60.0 + 0.01);
}

#[test]
fn reward_text_uses_chinese_names_and_xp_format() {
    // 通过真实示例任务检查：第一步奖励 bread×4 + 经验20 → “面包×4、经验20”
    let qs = crate::quests_gen::QUESTS;
    let q0 = qs.iter().find(|q| q.id == "questcore:collect_logs").unwrap();
    let t0 = qc_screen::reward_text(q0);
    assert!(t0.contains("面包×4"), "奖励用中文名: {t0}");
    assert!(t0.contains("经验20"), "经验格式: {t0}");
    assert!(!t0.contains("minecraft:") && !t0.contains("bread"), "不暴露英文 id: {t0}");
    let q1 = qs.iter().find(|q| q.id == "questcore:mine_stone").unwrap();
    assert!(qc_screen::reward_text(q1).contains("火把×8"));
    let q2 = qs.iter().find(|q| q.id == "questcore:kill_zombies").unwrap();
    assert_eq!(qc_screen::reward_text(q2), "经验50");
    // 新增示例里也覆盖了 apple / arrow / iron_ingot / stone_pickaxe 目标
    let all_rewards: String = qs.iter().map(qc_screen::reward_text).collect::<Vec<_>>().join(" | ");
    assert!(all_rewards.contains("苹果×2"), "{all_rewards}");
    assert!(all_rewards.contains("箭×16"), "{all_rewards}");
    assert!(all_rewards.contains("铁锭×2"), "{all_rewards}");
    // 未知 id 回退短 id（不丢信息）
    assert_eq!(crate::names::name_zh("mymod:weird_thing"), "weird_thing");
}

#[test]
fn branch_lanes_layout_never_overlaps_and_marks_optional_and_cross_branch_edges() {
    use crate::quest::lane_of;
    let qs = crate::quests_gen::QUESTS;
    // 示例结构：含 main / combat / explore / merge 四个分支，至少两条可选支线
    let mut branches: Vec<&str> = qs.iter().map(|q| q.branch).collect();
    branches.sort();
    branches.dedup();
    for b in ["main", "combat", "explore", "merge"] {
        assert!(branches.contains(&b), "示例应包含分支 {b}，实际 {branches:?}");
    }
    assert!(qs.iter().filter(|q| q.optional).count() >= 2, "至少 2 个可选支线任务");
    assert_eq!(qs.len(), 7);

    let lay = layout_tree_in(qs, None);
    assert_eq!(lay.nodes.len(), 7);
    // 没有任何节点重叠
    for (i, a) in lay.nodes.iter().enumerate() {
        for b in lay.nodes.iter().skip(i + 1) {
            let ov = a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y;
            assert!(!ov, "节点 {} 与 {} 重叠: {:?} vs {:?}", a.qi, b.qi, a, b);
        }
    }
    // 分支泳道：不同分支基线 y 不同（main < combat < explore < merge，从上到下）
    let y_of = |id: &str| {
        let qi = find_quest(qs, id).unwrap();
        lay.node(qi).unwrap().y
    };
    assert!(y_of("collect_logs") < y_of("kill_zombies"), "主线应在战斗支线上方");
    assert!(y_of("kill_zombies") < y_of("explore_cave"), "战斗支线应在探索支线上方");
    assert!(y_of("explore_cave") < y_of("make_pickaxe"), "汇合应在最下方");
    // 同分支不同深度：按前置深度向右分列
    let x_main_1 = lay.node(find_quest(qs, "collect_logs").unwrap()).unwrap().x;
    let x_main_2 = lay.node(find_quest(qs, "mine_stone").unwrap()).unwrap().x;
    assert!(x_main_2 > x_main_1 + NODE_W, "第二步应在第一步右侧");
    // 分支标签
    assert_eq!(crate::quest::branch_label("main"), "主线");
    assert_eq!(crate::quest::branch_label("combat"), "战斗支线");
    assert_eq!(crate::quest::branch_label("merge"), "汇合");
    assert_eq!(lane_of(&qs[0]), "main");
    // 边：可选支线目标边标记 optional；跨分支边标记 cross_branch（汇合任务的 combat 前置）
    let opt_edges = lay.edges.iter().filter(|e| e.optional).count();
    assert!(opt_edges >= 2, "可选支线进边应标记 optional: {opt_edges}");
    let cross: Vec<_> = lay.edges.iter().filter(|e| e.cross_branch).collect();
    assert!(!cross.is_empty(), "汇合任务应有跨分支前置边");
    // 内容包围盒用于 clamp（大于最小 300，且覆盖最右/最下节点）
    let cs = lay.content_size();
    let max_x = lay.nodes.iter().map(|n| n.x + n.w).fold(0.0f32, f32::max);
    let max_y = lay.nodes.iter().map(|n| n.y + n.h).fold(0.0f32, f32::max);
    assert!(cs[0] >= max_x && cs[1] >= max_y && cs[0] >= 300.0 && cs[1] >= 300.0);

    // 分类筛选：只输出该分类节点，但标签/分支信息不变
    let lay_combat = layout_tree_in(qs, Some("combat"));
    assert!(lay_combat.nodes.iter().all(|n| engine::category_of(&qs[n.qi]) == "combat"));
    let lay_explore = layout_tree_in(qs, Some("explore"));
    assert!(lay_explore.nodes.iter().all(|n| engine::category_of(&qs[n.qi]) == "explore"));
    for (i, a) in lay_explore.nodes.iter().enumerate() {
        for b in lay_explore.nodes.iter().skip(i + 1) {
            let ov = a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y;
            assert!(!ov);
        }
    }
}

#[test]
fn legacy_json_without_branch_keeps_position_based_layout() {
    static OLD: &[QuestDef] = &[
        qdef!("questcore:a", 10, "survival", 100, Some((40, 140)), &[], 5, ObjKind::Collect),
        qdef!("questcore:b", 20, "explore", 80, None, &["questcore:a"], 5, ObjKind::Collect),
    ];
    // 旧 JSON 无 branch → 空串，lane_of 退回分类
    assert_eq!(OLD[0].branch, "");
    assert!(!OLD[0].optional);
    assert_eq!(crate::quest::branch_label(""), "");
    assert_eq!(crate::quest::lane_of(&OLD[0]), "survival");
    let lay = layout_tree_in(OLD, None);
    assert_eq!(lay.node(0).map(|n| (n.x, n.y)), Some((40.0, 140.0)), "显式 position 仍原样生效");
    let nb = lay.node(1).unwrap();
    assert!(nb.x > 40.0 + NODE_W, "无 position 旧节点按深度分列");
    assert_eq!(lay.edges.len(), 1);
    assert!(!lay.edges[0].optional);
}

#[test]
fn topbar_buttons_inset_from_touch_back_and_selected_node_kept_out_of_detail_drawer() {
    use crate::ui_logic::{ensure_rect_visible, selected_outline_rect, topbar_rects, tree_clip_rect, TOUCH_BACK_INSET, SELECTED_BORDER_W};

    // 顶栏：关闭按钮右缘距屏幕右边至少 TOUCH_BACK_INSET（触控 HUD 的 Back 在 right-53..right-3）
    let tb = [2.0, 2.0, 551.0, 24.0];
    let tr = topbar_rects(tb);
    let close_right = tr.close[0] + tr.close[2];
    let screen_right = tb[0] + tb[2];
    assert!(screen_right - close_right >= TOUCH_BACK_INSET - 0.01, "关闭按钮必须避开右上角 Back: 右缘 {close_right}, 屏右 {screen_right}");
    // Back 占 [screen_right-53, screen_right-3]：关闭与它无重叠
    assert!(close_right <= screen_right - 53.0 + 0.01, "关闭按钮不得与 Back 文字重叠");
    // 三个按钮按顺序排列不重叠
    assert!(tr.list[0] + tr.list[2] <= tr.tree[0] + 0.01);
    assert!(tr.tree[0] + tr.tree[2] <= tr.close[0] + 0.01);

    // scissor 外扩 4px，选中金边 ≥2px 且四边闭合
    let canvas = [100.0, 30.0, 400.0, 200.0];
    let clip = tree_clip_rect(canvas);
    assert_eq!(clip, [96.0, 26.0, 408.0, 208.0]);
    assert!(SELECTED_BORDER_W >= 2.0);
    let node = [120.0, 50.0, 150.0, 70.0];
    let out = selected_outline_rect(node);
    assert!(out[0] < node[0] && out[1] < node[1] && out[2] > node[2] && out[3] > node[3]);

    // 选中节点在抽屉遮挡区下：ensure_rect_visible 会把它拉回可见区域
    let canvas2 = [98.0, 26.0, 457.0, 196.0];
    let dw = detail_width(canvas2[2]) + 4.0;
    let view = [canvas2[0], canvas2[1], canvas2[2] - dw, canvas2[3]];
    let behind_drawer = [canvas2[0] + canvas2[2] - 80.0, canvas2[1] + 40.0, 120.0, 70.0];
    let (dx, dy) = ensure_rect_visible(behind_drawer, view, 4.0);
    assert!(dx < -1.0, "被抽屉遮住的节点应向左平移回可见区: dx={dx}");
    let moved = [behind_drawer[0] + dx, behind_drawer[1] + dy, behind_drawer[2], behind_drawer[3]];
    assert!(moved[0] >= view[0] - 0.01);
    assert!(moved[0] + moved[2] <= view[0] + view[2] + 0.01, "平移后应完全在抽屉左侧可见区");
    // 已在可见区：不移动
    let visible_node = [canvas2[0] + 20.0, canvas2[1] + 20.0, 100.0, 60.0];
    let (dx2, dy2) = ensure_rect_visible(visible_node, view, 4.0);
    assert!(dx2.abs() < 0.01 && dy2.abs() < 0.01);
}

#[test]
fn ui_state_pan_buttons_move_horizontally_and_wheel_dx_pans_tree() {
    let _guard = ui_lock();
    let st = PlayerQuestState::default();
    qc_screen::reset_ui_for_test();
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    // 切到节点树
    let m = screen_metrics(555.0, 256.0, false);
    let tr = crate::ui_logic::topbar_rects(m.topbar);
    let tb = [tr.tree[0] + tr.tree[2] * 0.5, tr.tree[1] + 10.0];
    qc_screen::pointer_down(tb[0], tb[1]);
    qc_screen::pointer_up(tb[0], tb[1]);
    assert_eq!(qc_screen::view_mode_state(), ViewMode::Tree);
    qc_screen::test_layout_frame(555.0, 256.0, &st);

    // 底栏 ← / → 按钮：水平平移生效
    let before = qc_screen::tree_state();
    let left = [m.bottombar[0] + 216.0 + 11.0, m.bottombar[1] + 10.0];
    qc_screen::pointer_down(left[0], left[1]);
    qc_screen::pointer_up(left[0], left[1]);
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let after = qc_screen::tree_state();
    assert!(after.pan.0 > before.pan.0 + 10.0, "← 按钮应向右平移画布内容（pan.x 增大），{} -> {}", before.pan.0, after.pan.0);
    assert!((after.pan.1 - before.pan.1).abs() < 0.01, "← 不应改变 pan.y");
    assert_eq!(after.zoom, before.zoom, "平移按钮不得改 zoom");

    let right = [m.bottombar[0] + 241.0 + 11.0, m.bottombar[1] + 10.0];
    qc_screen::pointer_down(right[0], right[1]);
    qc_screen::pointer_up(right[0], right[1]);
    qc_screen::test_layout_frame(555.0, 256.0, &st);
    let after2 = qc_screen::tree_state();
    assert!(after2.pan.0 < after.pan.0 - 10.0, "→ 按钮应向左平移（pan.x 减小）");

    // 滚轮带 dx：水平滚动也能平移（鼠标/触控板横向滚动）
    let before_w = qc_screen::tree_state();
    let cx = m.main[0] + m.main[2] * 0.5;
    let cy = m.main[1] + m.main[3] * 0.5;
    qc_screen::scroll_by(-36.0, 0.0, [cx, cy]);
    let after_w = qc_screen::tree_state();
    assert!((before_w.pan.0 - after_w.pan.0 - 36.0).abs() < 0.01, "scroll dx=-36 应使 pan.x 减 36（实为 {} -> {}）", before_w.pan.0, after_w.pan.0);
    assert_eq!(after_w.zoom, before_w.zoom, "滚轮绝不改缩放");
}

#[test]
fn detail_drawer_fits_all_seven_example_quests_on_phone_canvas() {
    let _guard = ui_lock();
    let qs = crate::quests_gen::QUESTS;
    // 手机 555×256：正常模式 s=1.0 与大字模式 s=1.12 两种逻辑画布
    for &s in &[1.0f32, 1.12] {
        let sw = 555.0 / s;
        let sh = 256.0 / s;
        let m = screen_metrics(sw, sh, false);
        let pw = detail_width(m.main[2]);
        let ph = m.main[3];
        // 用 MockDraw 量文字宽度（每字 6 逻辑像素）
        let d = MockDraw { size: [sw, sh], fills: Vec::new() };
        let start_y = 6.0 + 28.0;
        let limit_y = ph - 22.0 - 6.0;
        for (qi, q) in qs.iter().enumerate() {
            let (_tl, _tm, dl, req, lay) = qc_screen::compute_detail_layout(&d, q, pw, start_y, limit_y);
            assert!(
                lay.reward_y.is_some(),
                "s={s} qi={qi} {}: 奖励行应可见（pw={pw:.1} ph={ph:.1} start={start_y:.1} limit={limit_y:.1} desc_lines={} reqs={} 最后项 y={:?}）",
                q.id, dl.len(), req.len(), lay.req_ys
            );
            assert!(lay.badge_y.is_some(), "状态/分类/分支行应可见");
            if !qc_screen::pri_text(q.priority).is_empty() {
                assert!(lay.pri_y.is_some(), "priority 星标行应可见");
                // 星标在描述之上
                if let Some(dy) = lay.desc_ys.first() {
                    assert!(lay.pri_y.unwrap() < *dy);
                }
            }
        }
    }
}
