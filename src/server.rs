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

pub fn state_get(host: &mut dyn Host, uuid: u128) -> Option<QuestProgress> {
    crate::PROGRESS_KEY.get()?.get(host, holder(uuid), |v| v.clone()).ok()
}

/// 只在进度确实变化时调用 `set`（持久化）并 `sync_data`（立即同步客户端），绝不每 tick 写附件。
pub fn commit_state(host: &mut dyn ServerHost, player: PlayerRef, st: QuestProgress) {
    let uuid = player.uuid();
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
    commit_state(host, player, st.clone());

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

pub fn on_player_login(host: &mut dyn ServerHost, player: PlayerRef) {
    // 登录时确保新玩家默认追踪首个可追踪任务，并向客户端同步一次副本
    if let Some(mut st) = state_get(host, player.uuid()) {
        let mut changed = false;
        if st.tracked_id.is_none() && st.progress.is_empty() && st.completed.is_empty() {
            if let Some(qi) = progress::first_trackable(&st, &catalog().quests) {
                st.tracked_id = Some(catalog().quests[qi].id.clone());
                changed = true;
            }
        }
        let before = st.clone();
        progress::normalize(&mut st, catalog());
        if changed || st != before {
            commit_state(host, player, st);
        } else if let Some(k) = crate::PROGRESS_KEY.get() {
            let _ = k.sync_data(host, holder(player.uuid()));
        }
    }
    tell(
        host,
        player,
        "§b[QuestCore] 任务书已就绪：输入 /quest 或 /qc 或按 K 打开任务书，合成「书+纸」获得任务手册右键打开。",
    );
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
    commit_state(host, player, st);
    Ok(format!("§b[任务] 正在追踪：{label}"))
}

pub fn cmd_untrack(host: &mut dyn ServerHost, player: PlayerRef) -> String {
    if let Some(mut st) = state_get(host, player.uuid()) {
        progress::untrack(&mut st);
        commit_state(host, player, st);
    }
    "§e[任务] 已取消追踪（当前没有追踪任务时 HUD 不显示）".to_string()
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
    commit_state(host, player, st);
    let _ = player.action_bar(host, Text::literal(format!("§a奖励已到账：{reward_summary}")));
    Ok(format!("§a[任务] 已领取「{}」奖励：{}", q.title, reward_summary))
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
