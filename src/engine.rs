//! 纯逻辑任务引擎：规范化 id、前置解锁、稳定状态分类、进度推进、奖励清单与自动追踪。

use crate::quest::{canon_id, find_quest, is_tag_pattern, QuestDef};
use crate::quests_gen;
use crate::state::PlayerQuestState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestStatus {
    /// 前置未满足（未解锁）
    Locked,
    /// 已解锁、未完成、尚未开始进度也未显式追踪（可解锁/已解锁）
    Unlocked,
    /// 进行中（已解锁未完成，已有进度或被当前追踪）
    Active,
    /// 已完成
    Completed,
}

pub fn quests() -> &'static [QuestDef] {
    quests_gen::QUESTS
}

/// 前置判定：所有 `requires` 对应任务都已完成（id 规范化后按 id 匹配，不依赖下标）。
pub fn is_unlocked(st: &PlayerQuestState, qi: usize) -> bool {
    let Some(q) = quests().get(qi) else { return false };
    if st.is_done(qi) {
        return true;
    }
    q.requires
        .iter()
        .filter(|r| !r.trim().is_empty())
        .all(|req| find_quest(quests(), req).map(|rqi| st.is_done(rqi)).unwrap_or(false))
}

/// 对给定任务表判定解锁（方便单测传入自定义任务表）。
pub fn is_unlocked_in(st: &PlayerQuestState, quests: &[QuestDef], qi: usize) -> bool {
    let Some(q) = quests.get(qi) else { return false };
    if st.is_done(qi) {
        return true;
    }
    q.requires
        .iter()
        .filter(|r| !r.trim().is_empty())
        .all(|req| find_quest(quests, req).map(|rqi| st.is_done(rqi)).unwrap_or(false))
}

pub fn status_in(st: &PlayerQuestState, quests: &[QuestDef], qi: usize) -> QuestStatus {
    let Some(q) = quests.get(qi) else { return QuestStatus::Locked };
    if st.is_done(qi) {
        return QuestStatus::Completed;
    }
    if !is_unlocked_in(st, quests, qi) {
        return QuestStatus::Locked;
    }
    let has_progress = q
        .objectives
        .iter()
        .enumerate()
        .any(|(oi, _)| st.current_of(qi, oi) > 0);
    if has_progress || st.tracked_index() == Some(qi) {
        QuestStatus::Active
    } else {
        QuestStatus::Unlocked
    }
}

pub fn status_of(st: &PlayerQuestState, qi: usize) -> QuestStatus {
    let Some(q) = quests().get(qi) else { return QuestStatus::Locked };
    if st.is_done(qi) {
        return QuestStatus::Completed;
    }
    if !is_unlocked(st, qi) {
        return QuestStatus::Locked;
    }
    let has_progress = q
        .objectives
        .iter()
        .enumerate()
        .any(|(oi, _)| st.current_of(qi, oi) > 0);
    if has_progress || st.tracked_index() == Some(qi) {
        QuestStatus::Active
    } else {
        QuestStatus::Unlocked
    }
}

pub fn status_label(s: QuestStatus) -> &'static str {
    match s {
        QuestStatus::Locked => "未解锁",
        QuestStatus::Unlocked => "已解锁",
        QuestStatus::Active => "进行中",
        QuestStatus::Completed => "已完成",
    }
}

pub fn all_objectives_met(q: &QuestDef, counts: &[u32]) -> bool {
    q.objectives
        .iter()
        .enumerate()
        .all(|(i, o)| counts.get(i).copied().unwrap_or(0) >= o.count)
}

pub fn matches_plain(patterns: &[&str], target_id: &str) -> bool {
    patterns.iter().any(|p| {
        if p.starts_with('#') {
            false
        } else {
            *p == target_id
        }
    })
}

pub fn tag_patterns<'a>(patterns: &[&'a str]) -> Vec<&'a str> {
    patterns.iter().filter_map(|p| is_tag_pattern(p)).collect()
}

// ============================================================================
// 分类、排序与自动追踪
// ============================================================================

/// 分类页签顺序：按分类在任务定义中首次出现的顺序（稳定，不受 priority 影响）。
pub fn categories_in(quests: &[QuestDef]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for q in quests {
        let c = if q.category.trim().is_empty() { "default" } else { q.category.trim() };
        if !out.iter().any(|x| x == c) {
            out.push(c.to_string());
        }
    }
    out
}

pub fn categories() -> Vec<String> {
    categories_in(quests())
}

pub fn category_of(q: &QuestDef) -> &str {
    if q.category.trim().is_empty() { "default" } else { q.category }
}

/// 列表视图排序键：已解锁（含进行中/已解锁/已完成）优先于未解锁 → priority 降序 → order 升序 → 定义下标。
pub fn list_sort_key_in(st: &PlayerQuestState, quests: &[QuestDef], qi: usize) -> (u8, i32, i32, usize) {
    let locked_rank = if status_in(st, quests, qi) == QuestStatus::Locked { 1u8 } else { 0u8 };
    (locked_rank, -quests[qi].priority, quests[qi].order, qi)
}

pub fn list_order_for_category(st: &PlayerQuestState, cat_filter: Option<&str>) -> Vec<usize> {
    let qs = quests();
    let mut idxs: Vec<usize> = qs
        .iter()
        .enumerate()
        .filter(|(_, q)| match cat_filter {
            Some(c) if !c.is_empty() && c != "all" => category_of(q) == c,
            _ => true,
        })
        .map(|(i, _)| i)
        .collect();
    idxs.sort_by_key(|&qi| list_sort_key_in(st, qs, qi));
    idxs
}

/// 自动追踪候选：严格只从「已解锁且未完成」的任务中选，按 priority 降序 → order 升序 → 定义下标 稳定选择。
/// 若一个都没有（全部完成或全部未解锁），返回 None，调用方 HUD 不画。
pub fn auto_track_in(st: &PlayerQuestState, quests: &[QuestDef]) -> Option<usize> {
    quests
        .iter()
        .enumerate()
        .filter(|(qi, _)| !st.is_done(*qi) && is_unlocked_in(st, quests, *qi))
        .min_by_key(|(qi, q)| (-q.priority, q.order, *qi))
        .map(|(qi, _)| qi)
}



/// 有效追踪任务索引：显式追踪仍合法（已解锁且未完成）→ 用它；否则回落到自动追踪。
/// 注意：不会把已完成或锁定的 `tracked` 直接当成有效追踪返回给 HUD（但读取时不修改状态）。
pub fn effective_tracked_index_in(st: &PlayerQuestState, quests: &[QuestDef]) -> Option<usize> {
    if let Some(t) = st.tracked_index() {
        if t < quests.len() && !st.is_done(t) && is_unlocked_in(st, quests, t) {
            return Some(t);
        }
    }
    auto_track_in(st, quests)
}

pub fn tracked_quest_index(st: &PlayerQuestState) -> Option<usize> {
    hud_target_in(st, quests())
}

/// 把状态中的显式追踪字段修正为合法值（不存在/已完成/已锁定时回落到自动追踪或清空）。
/// 返回是否发生了修改。
pub fn ensure_valid_tracking_in(st: &mut PlayerQuestState, quests: &[QuestDef]) -> bool {
    let cur_ok = st
        .tracked_index()
        .map(|t| t < quests.len() && !st.is_done(t) && is_unlocked_in(st, quests, t))
        .unwrap_or(false);
    if cur_ok {
        return false;
    }
    let want = auto_track_in(st, quests);
    st.set_tracked(want)
}

pub fn ensure_valid_tracking(st: &mut PlayerQuestState) -> bool {
    ensure_valid_tracking_in(st, quests())
}

pub fn unlocked_ids(st: &PlayerQuestState, quests: &[QuestDef]) -> Vec<String> {
    quests
        .iter()
        .enumerate()
        .filter(|(qi, _)| !st.is_done(*qi) && is_unlocked_in(st, quests, *qi))
        .map(|(_, q)| canon_id(q.id))
        .collect()
}

// ============================================================================
// 进度推进与奖励
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewardGrant {
    pub item: Option<(String, i32)>,
    pub xp: i32,
}

#[derive(Clone, Debug, Default)]
pub struct AdvanceOutcome {
    pub changed: bool,
    pub completed_ids: Vec<String>,
    pub grants: Vec<RewardGrant>,
    pub auto_tracked: Option<String>,
}

pub fn advance_in(
    st: &mut PlayerQuestState,
    quests: &[QuestDef],
    kind: crate::quest::ObjKind,
    amount: u32,
    matched: &[Vec<bool>],
) -> AdvanceOutcome {
    let mut out = AdvanceOutcome::default();
    if amount == 0 {
        return out;
    }
    let prev_tracked = st.tracked_id(quests);

    for (qi, q) in quests.iter().enumerate() {
        if st.is_done(qi) || !is_unlocked_in(st, quests, qi) {
            continue;
        }
        let Some(m) = matched.get(qi) else { continue };
        if !m.iter().any(|&hit| hit) {
            continue;
        }
        let mut counts = st
            .counts_of(qi)
            .map(|c| (0..q.objectives.len()).map(|i| c.get(i).copied().unwrap_or(0)).collect::<Vec<_>>())
            .unwrap_or_else(|| vec![0; q.objectives.len()]);
        let mut any_inc = false;
        for (oi, obj) in q.objectives.iter().enumerate() {
            if obj.kind != kind || !m.get(oi).copied().unwrap_or(false) {
                continue;
            }
            let cur = counts.get(oi).copied().unwrap_or(0).min(obj.count);
            let next = cur.saturating_add(amount).min(obj.count);
            if next != cur {
                counts[oi] = next;
                any_inc = true;
            }
        }
        if any_inc {
            if all_objectives_met(q, &counts) {
                st.mark_done(qi);
                out.completed_ids.push(canon_id(q.id));
                for r in q.rewards {
                    match r.kind {
                        crate::quest::RewardKind::Item => out.grants.push(RewardGrant {
                            item: Some((r.id.to_string(), r.amount)),
                            xp: 0,
                        }),
                        crate::quest::RewardKind::Xp => {
                            out.grants.push(RewardGrant { item: None, xp: r.amount })
                        }
                    }
                }
            } else {
                st.set_progress(qi, counts);
            }
            out.changed = true;
        }
    }

    // 无论是否推进了进度，都保证追踪字段有效（指向已解锁未完成任务；全完成/全锁定则为 None）
    let prev_explicit = st.tracked_index().filter(|&t| t < quests.len() && !st.is_done(t) && is_unlocked_in(st, quests, t));
    let track_changed = ensure_valid_tracking_in(st, quests);
    if track_changed {
        out.changed = true;
    }
    let now_tracked = st.tracked_id(quests);
    // 只有在「完成了任务」或「原本显式追踪的任务失效」时才提示自动切换，避免开局首次拾取刷屏。
    if out.changed
        && now_tracked.as_deref() != prev_tracked.as_deref().map(canon_id).as_deref()
        && (!out.completed_ids.is_empty() || prev_explicit.is_some())
    {
        out.auto_tracked = now_tracked.clone();
    }
    out
}

/// HUD 与任务书共用的唯一追踪任务解析入口：已解锁未完成才有效，否则自动追踪，全无则 None。
pub fn hud_target_in(st: &PlayerQuestState, quests: &[QuestDef]) -> Option<usize> {
    effective_tracked_index_in(st, quests)
}

pub fn advance_with_matches(
    st: &mut PlayerQuestState,
    kind: crate::quest::ObjKind,
    amount: u32,
    matched: &[Vec<bool>],
) -> AdvanceOutcome {
    advance_in(st, quests(), kind, amount, matched)
}

pub fn track_in(st: &mut PlayerQuestState, quests: &[QuestDef], raw_id: &str) -> Result<String, String> {
    let Some(qi) = find_quest(quests, &crate::quest::normalize_id(raw_id)) else {
        return Err(format!("找不到任务 {}", canon_id(raw_id)));
    };
    if !is_unlocked_in(st, quests, qi) {
        let reqs: Vec<String> = quests[qi]
            .requires
            .iter()
            .map(|r| {
                find_quest(quests, r)
                    .map(|i| quests[i].title.to_string())
                    .unwrap_or_else(|| canon_id(r))
            })
            .collect();
        return Err(format!("任务「{}」尚未解锁（前置：{}）", quests[qi].title, reqs.join("、")));
    }
    st.set_tracked(Some(qi));
    Ok(quests[qi].title.to_string())
}

pub fn track(st: &mut PlayerQuestState, raw_id: &str) -> Result<String, String> {
    track_in(st, quests(), raw_id)
}

pub fn untrack(st: &mut PlayerQuestState) -> bool {
    st.set_tracked(None)
}

#[derive(Clone, Debug, PartialEq)]
pub struct HudLine {
    pub text: String,
    pub ratio: f32,
}

/// HUD 用的有效追踪任务（自动追踪未显式写入时也能解析出来）。
pub fn hud_summary(st: &PlayerQuestState) -> Vec<HudLine> {
    let qs = quests();
    let mut lines = Vec::new();
    let Some(qi) = tracked_quest_index(st) else {
        return lines;
    };
    let q = &qs[qi];
    let counts = st
        .counts_of(qi)
        .map(|c| (0..q.objectives.len()).map(|i| c.get(i).copied().unwrap_or(0)).collect::<Vec<_>>())
        .unwrap_or_else(|| vec![0; q.objectives.len()]);
    for (oi, obj) in q.objectives.iter().enumerate() {
        let c = counts.get(oi).copied().unwrap_or(0).min(obj.count);
        let label = if obj.label.is_empty() { obj.kind.verb_zh() } else { obj.label };
        lines.push(HudLine {
            text: format!("{}: {} {}/{}", obj.kind.verb_zh(), label, c, obj.count),
            ratio: if obj.count > 0 { c as f32 / obj.count as f32 } else { 1.0 },
        });
    }
    lines
}
