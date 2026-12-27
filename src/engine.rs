//! 纯逻辑任务引擎：前置解锁、目标匹配规则、进度推进、自动追踪与展示计算。

use crate::quest::{find_quest, is_tag_pattern, normalize_id, ObjKind, QuestDef};
use crate::state::PlayerQuestState;
use crate::quests_gen;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestStatus {
    Locked,
    Active,
    Completed,
}

pub fn quests() -> &'static [QuestDef] {
    quests_gen::QUESTS
}

pub fn is_unlocked(st: &PlayerQuestState, qi: usize) -> bool {
    let Some(q) = quests().get(qi) else { return false };
    if st.is_done(qi) {
        return true;
    }
    q.requires.iter().all(|req| {
        find_quest(quests(), req).map(|rqi| st.is_done(rqi)).unwrap_or(false)
    })
}

pub fn status_of(st: &PlayerQuestState, qi: usize) -> QuestStatus {
    if st.is_done(qi) {
        QuestStatus::Completed
    } else if is_unlocked(st, qi) {
        QuestStatus::Active
    } else {
        QuestStatus::Locked
    }
}

pub fn status_label(s: QuestStatus) -> &'static str {
    match s {
        QuestStatus::Locked => "未解锁",
        QuestStatus::Active => "进行中",
        QuestStatus::Completed => "已完成",
    }
}

pub fn counts_or_zero(st: &PlayerQuestState, qi: usize) -> Vec<u32> {
    let q = &quests()[qi];
    st.counts_of(qi)
        .map(|c| (0..q.objectives.len()).map(|i| c.get(i).copied().unwrap_or(0)).collect())
        .unwrap_or_else(|| vec![0; q.objectives.len()])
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

/// 一次事件给玩家 `uuid` 的进度推进（纯逻辑：调用方提供匹配结果 `matched[objective_index]`）。
pub fn advance_with_matches(
    st: &mut PlayerQuestState,
    kind: ObjKind,
    amount: u32,
    matched: &[Vec<bool>],
) -> AdvanceOutcome {
    let mut out = AdvanceOutcome::default();
    if amount == 0 {
        return out;
    }
    for (qi, q) in quests().iter().enumerate() {
        if st.is_done(qi) || !is_unlocked(st, qi) {
            continue;
        }
        let Some(m) = matched.get(qi) else { continue };
        if !m.iter().any(|&hit| hit) {
            continue;
        }
        let mut counts = counts_or_zero(st, qi);
        let mut any_inc = false;
        for (oi, obj) in q.objectives.iter().enumerate() {
            if obj.kind != kind || !m.get(oi).copied().unwrap_or(false) {
                continue;
            }
            let cur = counts.get(oi).copied().unwrap_or(0).min(obj.count);
            let next = cur.saturating_add(amount).min(obj.count);
            if next != cur {
                if oi < counts.len() {
                    counts[oi] = next;
                    any_inc = true;
                }
            }
        }
        if any_inc {
            let finished = all_objectives_met(q, &counts);
            if finished {
                st.mark_done(qi);
                out.completed_ids.push(q.id.to_string());
                for r in q.rewards {
                    match r.kind {
                        crate::quest::RewardKind::Item => {
                            out.grants.push(RewardGrant {
                                item: Some((r.id.to_string(), r.amount)),
                                xp: 0,
                            });
                        }
                        crate::quest::RewardKind::Xp => {
                            out.grants.push(RewardGrant { item: None, xp: r.amount });
                        }
                    }
                }
            } else {
                let _ = st.set_progress(qi, counts);
            }
            out.changed = true;
        }
    }

    // 自动追踪：若当前没有追踪任务（或追踪的任务已完成），自动追踪第一个进行中的任务。
    let need_auto = st.tracked_index().map(|t| st.is_done(t)).unwrap_or(true);
    if need_auto {
        if let Some(nqi) = first_active(st) {
            if st.set_tracked(Some(nqi)) {
                out.auto_tracked = Some(quests()[nqi].id.to_string());
            }
        }
    }
    out
}

pub fn first_active(st: &PlayerQuestState) -> Option<usize> {
    quests()
        .iter()
        .enumerate()
        .filter(|(qi, _)| status_of(st, *qi) == QuestStatus::Active)
        .min_by_key(|(_, q)| q.order)
        .map(|(qi, _)| qi)
}

/// 追踪指定任务：未解锁时拒绝并返回原因。
pub fn track(st: &mut PlayerQuestState, raw_id: &str) -> Result<&'static str, String> {
    let norm = normalize_id(raw_id);
    let Some(qi) = find_quest(quests(), &norm) else {
        return Err(format!("找不到任务 {norm}"));
    };
    if !is_unlocked(st, qi) {
        let reqs: Vec<&str> = quests()[qi].requires.to_vec();
        return Err(format!("任务「{}」尚未解锁（前置：{}）", quests()[qi].title, reqs.join(", ")));
    }
    st.set_tracked(Some(qi));
    Ok(quests()[qi].title)
}

pub fn untrack(st: &mut PlayerQuestState) -> bool {
    st.set_tracked(None)
}

/// 当前应展示的任务索引：优先玩家显式追踪且仍存在的任务，否则第一个进行中的任务。
pub fn tracked_quest_index(st: &PlayerQuestState) -> Option<usize> {
    match st.tracked_index().filter(|&t| t < quests().len()) {
        Some(t) => Some(t),
        None => first_active(st),
    }
}

/// HUD 摘要行（纯数据，label 直接用于 draw）。
#[derive(Clone, Debug, PartialEq)]
pub struct HudLine {
    pub text: String,
    pub ratio: f32,
}

pub fn hud_summary(st: &PlayerQuestState) -> Vec<HudLine> {
    let mut lines = Vec::new();
    let tracked = st.tracked_index().filter(|&t| t < quests().len()).or_else(|| first_active(st));
    let Some(qi) = tracked else {
        lines.push(HudLine { text: "全部任务已完成！".into(), ratio: 1.0 });
        return lines;
    };
    let q = &quests()[qi];
    if status_of(st, qi) == QuestStatus::Completed {
        lines.push(HudLine { text: format!("✔ {} 已完成", q.title), ratio: 1.0 });
        return lines;
    }
    let counts = counts_or_zero(st, qi);
    for (oi, obj) in q.objectives.iter().enumerate() {
        let c = counts.get(oi).copied().unwrap_or(0).min(obj.count);
        let label = if obj.label.is_empty() {
            obj.kind.verb_zh()
        } else {
            obj.label
        };
        lines.push(HudLine {
            text: format!("{}: {} {}/{}", obj.kind.verb_zh(), label, c, obj.count),
            ratio: if obj.count > 0 { c as f32 / obj.count as f32 } else { 1.0 },
        });
    }
    lines
}
