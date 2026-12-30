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

/// 目标类型所属的「标签领域」：物品 / 方块 / 实体 / 无。
/// 同领域的任务共享一张引用标签表（避免 item_tags 的全量遍历开销）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum TagArea {
    Item,
    Block,
    Entity,
    None,
}

fn tag_area(kind: ObjType) -> TagArea {
    match kind {
        ObjType::Craft
        | ObjType::SubmitItem
        | ObjType::Smelt
        | ObjType::Fish
        | ObjType::Enchant
        | ObjType::Trade => TagArea::Item,
        ObjType::Break | ObjType::Place => TagArea::Block,
        ObjType::Kill | ObjType::Tame => TagArea::Entity,
        ObjType::Sleep | ObjType::Dimension => TagArea::None,
    }
}

fn referenced_tags_for(kind: ObjType) -> &'static [String] {
    static ITEM_TAGS: OnceLock<Vec<String>> = OnceLock::new();
    static BLOCK_TAGS: OnceLock<Vec<String>> = OnceLock::new();
    static ENTITY_TAGS: OnceLock<Vec<String>> = OnceLock::new();
    let area = tag_area(kind);
    let cell = match area {
        TagArea::Item => &ITEM_TAGS,
        TagArea::Block => &BLOCK_TAGS,
        TagArea::Entity => &ENTITY_TAGS,
        TagArea::None => return &[],
    };
    cell.get_or_init(|| {
        let mut out = BTreeSet::new();
        for q in &catalog().quests {
            if tag_area(q.objective.kind) != area {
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
    announce_completions(host, player, &st, &before_completed);
}

/// 新完成的任务逐个播报（action bar + 聊天）。
fn announce_completions(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    st: &QuestProgress,
    before_completed: &BTreeSet<String>,
) {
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

/// 玩家放置方块（`entity_place` 中 placer 经判定为玩家时调用）。
pub fn on_block_placed(host: &mut dyn ServerHost, uuid: u128, block: BlockKey, count: u32) {
    let c = block_candidates(host, block);
    on_progress_event(host, uuid, ObjType::Place, c, count.max(1));
}

/// 驯服动物（`animal_tame` 的 tamer）。
pub fn on_animal_tamed(host: &mut dyn ServerHost, uuid: u128, kind: &str) {
    let c = entity_candidates(host, kind);
    on_progress_event(host, uuid, ObjType::Tame, c, 1);
}

/// 村民 / 流浪商人交易（`trade_with_villager`）：结果物品与商人类型都作为候选，
/// 目标写 `*`、物品 id 或商人实体 id 都能命中。
pub fn on_villager_trade(host: &mut dyn ServerHost, uuid: u128, item: ItemKey, kind: &str) {
    let mut c = item_candidates(host, item);
    if !kind.is_empty() {
        c.insert(kind.to_string());
    }
    on_progress_event(host, uuid, ObjType::Trade, c, 1);
}

/// 维度 id 规范化：去空白、转小写、无命名空间补 `minecraft:`。
pub fn canon_dimension(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return s;
    }
    if s.contains(':') {
        s
    } else {
        format!("minecraft:{s}")
    }
}

/// 跨维度传送落地（`player_changed_dimension`）：每次传送只触发一次，无需节流。
pub fn on_dimension_changed(host: &mut dyn ServerHost, uuid: u128, to: &str) {
    let id = canon_dimension(to);
    if id.is_empty() {
        return;
    }
    let c = BTreeSet::from([id]);
    on_progress_event(host, uuid, ObjType::Dimension, c, 1);
}

/// 入睡（`player_bed_leave` 中排除了 `wake_immediately` 后调用）。
/// `day` 为当前世界天数（`day_time / 24000`）：同一天同一任务只计一次。
pub fn on_slept(host: &mut dyn ServerHost, uuid: u128, day: i64) {
    let Some(player) = host.player(uuid) else { return };
    let Some(mut st) = state_get(host, uuid) else { return };
    let before_completed: BTreeSet<String> = st.completed.clone();
    if !progress::advance_sleep(&mut st, catalog(), day) {
        return;
    }
    commit_state(host, player.uuid(), st.clone());
    announce_completions(host, player, &st, &before_completed);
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

/// 随机奖励用的伪随机种子：时间 + 玩家 uuid 混洗，避免每次登录同序。
fn rng_seed(uuid: u128) -> i64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mix = nanos ^ (uuid as u64).rotate_left(17) ^ ((uuid >> 64) as u64);
    (mix as i64).wrapping_mul(0x2545F4914F6CDD1D) ^ 0x5DEECE66D
}

/// 发放一次随机奖励：按权重抽 `rolls` 次，逐个 give。
/// 返回面向玩家的中文结果（如「苹果 x4」）；池子坏掉/物品全不存在时返回 Err（不标已领）。
fn grant_random_reward(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    rolls: u32,
    pool: &[crate::quest_def::PoolEntry],
) -> Result<String, String> {
    use mod_api::{LegacyRandomSource, RandomSource};
    let total = crate::quest_def::pool_total(pool);
    if total == 0 {
        log::warn!(target: "questcore", "random reward skipped: empty or zero-weight pool for player {}", player.uuid());
        return Err("随机奖励池为空，无法发放".to_string());
    }
    let mut rng = LegacyRandomSource::new(rng_seed(player.uuid()));
    let mut got: Vec<String> = Vec::new();
    for _ in 0..rolls.max(1) {
        let bound = total.min(i32::MAX as u32) as i32;
        let roll = rng.next_int_bound(bound.max(1)).max(0) as u32;
        let Some(idx) = crate::quest_def::pick_weighted(pool, roll) else {
            log::warn!(target: "questcore", "random reward roll {roll}/{total} hit nothing; skipped");
            continue;
        };
        let entry = &pool[idx];
        let ok_item = Identifier::parse(&entry.item)
            .ok()
            .and_then(|id| host.item_key(&id))
            .is_some();
        if !ok_item {
            log::warn!(target: "questcore", "random reward entry item '{}' unknown; skipped", entry.item);
            continue;
        }
        if run_as(host, player, &format!("give @s {} {}", entry.item, entry.count)) {
            got.push(format!(
                "{} x{}",
                crate::quest_def::label_of_item_id(&entry.item),
                entry.count
            ));
        } else {
            log::warn!(target: "questcore", "random reward give failed for '{}' x{}", entry.item, entry.count);
        }
    }
    if got.is_empty() {
        return Err("随机奖励发放失败（池内物品都无法发放）".to_string());
    }
    Ok(got.join("、"))
}

pub fn cmd_claim(host: &mut dyn ServerHost, player: PlayerRef, raw_id: &str) -> Result<String, String> {
    let mut st = state_get(host, player.uuid()).ok_or("进度附件未就绪")?;
    let qi = progress::can_claim(&mut st, catalog(), raw_id)?;
    let q = &catalog().quests[qi];
    let reward = q.reward.clone();
    let title = q.title.clone();

    // 服务端发放奖励：物品用玩家身份执行 give，经验走 PlayerRef::give_experience_points
    let reward_summary = match &reward {
        crate::quest_def::Reward::Item { item, count } => {
            let ok = run_as(host, player, &format!("give @s {item} {count}"));
            if !ok {
                return Err(format!(
                    "发放奖励失败（物品 {} 不存在？）",
                    crate::quest_def::label_of_item_id(item)
                ));
            }
            format!("{} x{count}", crate::quest_def::label_of_item_id(item))
        }
        crate::quest_def::Reward::Xp { count } => {
            let ok = player.give_experience_points(host, *count);
            if !ok {
                return Err(format!("发放经验奖励失败（+{count}）"));
            }
            format!("经验值 +{count}")
        }
        crate::quest_def::Reward::Random { rolls, pool } => {
            let got = grant_random_reward(host, player, *rolls, pool)?;
            let summary = format!("已领取随机奖励：{got}");
            let _ = player.action_bar(host, Text::literal(format!("§a{summary}")));
            progress::mark_claimed(&mut st, catalog(), qi);
            commit_state(host, player.uuid(), st);
            return Ok(format!("[任务] 已领取「{title}」随机奖励：{got}"));
        }
    };

    progress::mark_claimed(&mut st, catalog(), qi);
    commit_state(host, player.uuid(), st);
    let _ = player.action_bar(host, Text::literal(format!("§a奖励已到账：{reward_summary}")));
    Ok(format!("[任务] 已领取「{title}」奖励：{reward_summary}"))
}

/// 纯逻辑：给定背包格 (slot, item_id, count) 列表，算出要扣哪些格、每格扣多少。
/// 返回 `None` 表示总数不够（调用方必须拒绝，不扣任何东西）。
pub fn plan_deduction(
    stacks: &[(u32, BTreeSet<String>, u32)],
    target: &str,
    need: u32,
) -> Option<Vec<(u32, u32)>> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    let mut left = need;
    for (slot, cands, count) in stacks {
        if left == 0 {
            break;
        }
        if !target_matches_any(target, cands) {
            continue;
        }
        let take = (*count).min(left);
        if take > 0 {
            out.push((*slot, take));
            left -= take;
        }
    }
    if left > 0 {
        None
    } else {
        Some(out)
    }
}

/// `/quest submit <id>`：校验已解锁未完成 + 背包足够 -> 扣除物品 -> 标记目标达成（可领奖）。
pub fn cmd_submit(host: &mut dyn ServerHost, player: PlayerRef, raw_id: &str) -> Result<String, String> {
    let mut st = state_get(host, player.uuid()).ok_or("进度附件未就绪")?;
    let qi = progress::can_submit(&mut st, catalog(), raw_id)?;
    let q = &catalog().quests[qi];
    let target = q.objective.target.clone();
    let need_total = q.objective.count;
    let title = q.title.clone();
    let label = crate::quest_def::label_of_target(&target);

    // 1) 只读扫背包（主背包 0..36），用纯函数规划要扣哪些格
    let scanned: Vec<(u32, BTreeSet<String>, u32)> = player
        .with_inventory(host, |view| {
            view.iter()
                .filter(|(slot, _)| *slot < 36)
                .map(|(slot, stack)| (slot, item_candidates(host, stack.item()), stack.count()))
                .collect()
        })
        .ok_or_else(|| "读取背包失败，请稍后再试".to_string())?;
    let have: u32 = scanned
        .iter()
        .filter(|(_, cands, _)| target_matches_any(&target, cands))
        .map(|(_, _, c)| *c)
        .sum();
    let Some(plan) = plan_deduction(&scanned, &target, need_total) else {
        return Err(format!(
            "提交失败：{label} 不足（需要 {need_total}，背包只有 {have}）"
        ));
    };

    // 2) 扣物品：逐格写回剩余数量（0 -> 清空该格）
    for (slot, take) in &plan {
        let Some((_, _, count)) = scanned.iter().find(|(s, _, _)| s == slot) else {
            return Err("提交失败：背包格丢失".to_string());
        };
        let rest = count.saturating_sub(*take);
        let new_stack = if rest == 0 {
            None
        } else {
            let item_key = player
                .with_inventory(host, |view| view.get(*slot).map(|s| s.item()))
                .flatten();
            let Some(ik) = item_key else {
                return Err("提交失败：背包格读取失败".to_string());
            };
            match ItemStack::new(ik, rest) {
                Some(s) => Some(s),
                None => return Err("提交失败：物品数量异常".to_string()),
            }
        };
        if player.set_inventory_slot(host, *slot, new_stack).is_err() {
            return Err("提交失败：扣除背包物品失败".to_string());
        }
    }

    // 3) 标记目标达成（不自动领奖，保持与其它任务一致的手动领奖流程）
    progress::complete_submit(&mut st, catalog(), qi);
    commit_state(host, player.uuid(), st);
    let _ = player.action_bar(
        host,
        Text::literal(format!("§a[任务] 已提交：{label} x{need_total}")),
    );
    Ok(format!(
        "[任务] 已提交物品：{label} x{need_total}（「{title}」目标达成，可以领取奖励了）"
    ))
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
