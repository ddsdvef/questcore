//! 服务端权威逻辑：附件读写/同步、目标事件匹配、奖励发放。
//! 客户端永不直接改附件，只发送 `/questcore ...` 命令给服务端。

use std::collections::BTreeSet;
use std::sync::OnceLock;

use mod_api::*;

use crate::progress::{self, QuestProgress};
use crate::quest_def::{ObjType, catalog, target_matches_any};

fn holder(uuid: u128) -> Holder {
    Holder::Player(uuid)
}

pub fn state_get(host: &mut dyn ServerHost, uuid: u128) -> Option<QuestProgress> {
    let key = crate::PROGRESS_KEY.get()?;
    let mut st = key.get(host, holder(uuid), |v| v.clone()).ok()?;
    // 每次读取都按 prerequisites+completed 做拓扑清洗并刷新下发视图；脏了立即写回并 sync
    if progress::normalize(&mut st, catalog()) {
        log::warn!(target: "questcore", "dirty progress healed for player {}: completed={:?} progress={:?} tracked={:?}",
            uuid, st.completed, st.progress, st.tracked_id);
        commit_state(host, uuid, st.clone());
    }
    Some(st)
}

/// 只在进度确实变化时调用 `set`（持久化）并 `sync_data`（立即同步客户端），绝不每 tick 写附件。
pub fn commit_state(host: &mut dyn ServerHost, uuid: u128, st: QuestProgress) {
    let Some(key) = crate::PROGRESS_KEY.get() else { return };
    if key.set(host, holder(uuid), st).is_ok() {
        let _ = key.sync_data(host, holder(uuid));
    }
}

pub fn run_as(host: &mut dyn ServerHost, player: PlayerRef, cmd: &str) -> bool {
    player
        .entity()
        .run_command_with_output(host, cmd, PermissionLevel::Gamemasters, true)
        .success
}

fn tell(host: &mut dyn ServerHost, player: PlayerRef, msg: &str) {
    let _ = player.tell(host, Text::literal(msg.to_string()));
}

fn referenced_tags_for(kind: ObjType) -> &'static [String] {
    static ITEM_TAGS: OnceLock<Vec<String>> = OnceLock::new();
    static BLOCK_TAGS: OnceLock<Vec<String>> = OnceLock::new();
    static ENTITY_TAGS: OnceLock<Vec<String>> = OnceLock::new();
    let cell = match kind {
        ObjType::Craft => &ITEM_TAGS,
        ObjType::Break => &BLOCK_TAGS,
        ObjType::Kill => &ENTITY_TAGS,
    };
    cell.get_or_init(|| {
        let mut out = BTreeSet::new();
        for q in &catalog().quests {
            if q.objective.kind != kind {
                continue;
            }
            for token in q.objective.target.split('|') {
                let t = token.trim();
                if let Some(tag) = t.strip_prefix('#') {
                    let full = if tag.contains(':') { tag.to_string() } else { format!("minecraft:{tag}") };
                    out.insert(full);
                }
            }
        }
        out.into_iter().collect()
    })
}

fn item_candidates(host: &dyn Host, item: ItemKey) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Some(id) = item.id(host) {
        set.insert(id.to_string());
    }
    // 只检查任务配置里用到的物品 tag（避免 item_tags 的遍历开销）
    let tags = host.tags();
    for tag in referenced_tags_for(ObjType::Craft) {
        if let Ok(id) = Identifier::parse(tag) {
            if let Some(tk) = tags.key(&id) {
                if tags.is_in_tag(item, tk.typed::<ItemKey>()) == Some(true) {
                    set.insert(format!("#{tag}"));
                }
            }
        }
    }
    set
}

fn block_candidates(host: &dyn Host, block: BlockKey) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Some(id) = block.id(host) {
        set.insert(id.to_string());
    }
    let tags = host.tags();
    for tag in referenced_tags_for(ObjType::Break) {
        if let Ok(id) = Identifier::parse(tag) {
            if let Some(tk) = tags.key(&id) {
                if tags.block_in_tag(block, tk.typed::<BlockKey>()) == Some(true) {
                    set.insert(format!("#{tag}"));
                }
            }
        }
    }
    set
}

pub(crate) fn entity_candidates(host: &dyn Host, kind: &str) -> BTreeSet<String> {
    let mut set = BTreeSet::from([kind.to_string()]);
    for tag in referenced_tags_for(ObjType::Kill) {
        if host.entity_type_in_tag(kind, tag) {
            set.insert(format!("#{tag}"));
        }
    }
    set
}

pub fn on_item_event(host: &mut dyn ServerHost, uuid: u128, kind: ObjType, item: ItemKey, count: u32) {
    let c = item_candidates(host, item);
    on_progress_event(host, uuid, kind, c, count);
}

pub fn on_progress_event(
    host: &mut dyn ServerHost,
    uuid: u128,
    kind: ObjType,
    candidates: BTreeSet<String>,
    amount: u32,
) {
    if amount == 0 {
        return;
    }
    let Some(player) = host.player(uuid) else { return };
    let Some(mut st) = state_get(host, uuid) else { return };

    // 过滤到真正匹配当前类型任务目标的候选，保证纯函数语义精确
    let matched: BTreeSet<String> = candidates
        .iter()
        .filter(|token| {
            let single = BTreeSet::from([(*token).clone()]);
            catalog().quests.iter().any(|q| {
                q.objective.kind == kind && target_matches_any(&q.objective.target, &single)
            })
        })
        .cloned()
        .collect();
    if matched.is_empty() {
        return;
    }

    let before_completed: BTreeSet<String> = st.completed.clone();
    let changed = progress::advance(&mut st, catalog(), kind, &matched, amount);
    if !changed {
        return;
    }
    commit_state(host, player.uuid(), st.clone());

    for q in &catalog().quests {
        if st.completed.contains(&q.id) && !before_completed.contains(&q.id) {
            let _ = player.action_bar(
                host,
                Text::literal(format!("§a[任务] 目标达成：{} —— 打开任务书领取奖励", q.title)),
            );
            tell(host, player, &format!("§a[任务] 「{}」目标达成！输入 /quest 或手持任务手册右键领取奖励。", q.title));
        }
    }
}

pub fn on_block_broken(host: &mut dyn ServerHost, player: PlayerRef, block: BlockKey) {
    let c = block_candidates(host, block);
    on_progress_event(host, player.uuid(), ObjType::Break, c, 1);
}

fn give_book_once(host: &mut dyn ServerHost, player: PlayerRef) {
    let Some(mut st) = state_get(host, player.uuid()) else { return };
    if st.book_given {
        return;
    }
    let Ok(book_id) = Identifier::parse("questcore:quest_book") else { return };
    let Some(book_key) = host.item_key(&book_id) else { return };
    // 玩家背包里已经有任务手册（旧档/手动获得）就不再发
    let has_book = player
        .with_inventory(host, |view| {
            view.iter().any(|(_, s)| s.item() == book_key)
        })
        .unwrap_or(false);
    if !has_book {
        if let Some(stack) = ItemStack::new(book_key, 1) {
            match player.give_stack(host, stack) {
                Ok(None) => {}
                Ok(Some(_rest)) => {
                    tell(
                        host,
                        player,
                        "§e[QuestCore] 背包已满，任务手册掉落在你脚下，记得捡起。",
                    );
                }
                Err(_) => {
                    // 发放失败（极端情况）：不标记已发，下次登录再试；不崩不丢进度
                    tell(
                        host,
                        player,
                        "§e[QuestCore] 暂时无法发放任务手册，可输入 /quest 打开任务书。",
                    );
                    return;
                }
            }
        }
    }
    st.book_given = true;
    commit_state(host, player.uuid(), st);
}

pub fn on_player_login(host: &mut dyn ServerHost, player: PlayerRef) {
    ensure_player_synced(host, player.uuid(), true);
    give_book_once(host, player);
    tell(
        host,
        player,
        "§b[QuestCore] 任务书已就绪：按 K 或输入 /quest 打开，右键任务手册也可打开；右上角显示追踪进度。",
    );
}

/// 确保服务端存档已做拓扑清洗、写回（若有脏数据）并 sync 到客户端。
/// `assign_default_track` 为 true 时（登录），若全新存档无追踪则默认追踪首个可追踪任务。
pub fn ensure_player_synced(host: &mut dyn ServerHost, uuid: u128, assign_default_track: bool) {
    let Some(key) = crate::PROGRESS_KEY.get() else { return };
    let mut st = match key.get(host, holder(uuid), |v| v.clone()) {
        Ok(v) => v,
        Err(e) => {
            log::error!(target: "questcore", "failed to read progress attachment for {}: {:?}; using default", uuid, e);
            QuestProgress::default()
        }
    };
    let before_core = (st.tracked_id.clone(), st.completed.clone(), st.progress.clone(), st.rewarded.clone());
    progress::normalize(&mut st, catalog());
    if assign_default_track && st.tracked_id.is_none() {
        if let Some(qi) = progress::first_trackable(&st, &catalog().quests) {
            st.tracked_id = Some(catalog().quests[qi].id.clone());
            progress::refresh_synced_view(&mut st, catalog());
        }
    }
    let after_core = (st.tracked_id.clone(), st.completed.clone(), st.progress.clone(), st.rewarded.clone());
    if before_core != after_core {
        log::warn!(target: "questcore", "progress normalized on load/respawn for {}: tracked {:?} -> {:?}, completed {:?}, progress {:?}",
            uuid, before_core.0, st.tracked_id, st.completed, st.progress);
    }
    // 登录与重生只在边界各执行一次：写回落盘值并强制同步，确保客户端副本与服务端一致
    if key.set(host, holder(uuid), st).is_ok() {
        let _ = key.sync_data(host, holder(uuid));
    }
}

pub fn on_player_respawned(host: &mut dyn ServerHost, uuid: u128) {
    ensure_player_synced(host, uuid, false);
}

// ============================================================================
// 命令动作（服务端执行，返回消息由 commands.rs 统一发给玩家，避免重复聊天）
// ============================================================================

pub fn cmd_track(host: &mut dyn ServerHost, player: PlayerRef, raw_id: Option<&str>) -> Result<String, String> {
    let mut st = state_get(host, player.uuid()).ok_or("进度附件未就绪")?;
    progress::set_tracked(&mut st, catalog(), raw_id)?;
    let label = st
        .tracked_id
        .as_deref()
        .and_then(|id| catalog().find(id).map(|qi| catalog().quests[qi].title.as_str()))
        .unwrap_or("无");
    commit_state(host, player.uuid(), st);
    Ok(format!("[任务] 正在追踪：{label}"))
}

pub fn cmd_untrack(host: &mut dyn ServerHost, player: PlayerRef) -> String {
    if let Some(mut st) = state_get(host, player.uuid()) {
        progress::untrack(&mut st);
        commit_state(host, player.uuid(), st);
    }
    "[任务] 已取消追踪（当前没有追踪任务时 HUD 不显示）".to_string()
}

pub fn cmd_claim(host: &mut dyn ServerHost, player: PlayerRef, raw_id: &str) -> Result<String, String> {
    let mut st = state_get(host, player.uuid()).ok_or("进度附件未就绪")?;
    let qi = progress::can_claim(&mut st, catalog(), raw_id)?;
    let q = &catalog().quests[qi];
    let reward_summary = q.reward.summary();

    // 服务端发放奖励：物品用玩家身份执行 give，经验走 PlayerRef::give_experience_points
    match &q.reward {
        crate::quest_def::Reward::Item { item, count } => {
            let ok = run_as(host, player, &format!("give @s {item} {count}"));
            if !ok {
                return Err(format!("发放奖励失败（物品 {item} 不存在？）"));
            }
        }
        crate::quest_def::Reward::Xp { count } => {
            let ok = player.give_experience_points(host, *count);
            if !ok {
                return Err(format!("发放经验奖励失败（+{count}）"));
            }
        }
    }

    progress::mark_claimed(&mut st, catalog(), qi);
    commit_state(host, player.uuid(), st);
    let _ = player.action_bar(host, Text::literal(format!("§a奖励已到账：{reward_summary}")));
    Ok(format!("[任务] 已领取「{}」奖励：{}", q.title, reward_summary))
}

pub fn cmd_status(host: &mut dyn ServerHost, player: PlayerRef) -> String {
    let st = state_get(host, player.uuid()).unwrap_or_default();
    let done = st.completed.len();
    let total = catalog().quests.len();
    let mut out = format!("§b[任务] 总进度 {done}/{total}：");
    for q in &catalog().quests {
        let qi = catalog().find(&q.id).unwrap_or(0);
        let cur = progress::current_count(&st, q);
        let status = progress::status_of(&st, &catalog().quests, qi);
        out.push_str(&format!(
            "\n  [{}] {} ({cur}/{}) id={}",
            status.label(),
            q.title,
            q.objective.count,
            q.id
        ));
    }
    out
}
