//! 玩家独立任务进度模型、状态机与 NBT 持久化/同步编码。
//!
//! - `progress: BTreeMap<任务id, 当前计数>`：每个任务独立计数，互不覆盖；
//! - `completed` / `rewarded` 按任务 id 记录，插入新任务或重排顺序都不会错位；
//! - 只有已解锁且未完成的任务累积进度，达到目标后标记完成并停止累积；
//! - 只有服务端写附件；客户端只读同步副本。

use std::collections::{BTreeMap, BTreeSet};

use mod_api::{AttachmentError, CodecContext, Compound, Tag};

use crate::quest_def::{ObjType, Quest, QuestCatalog, canon_id, target_matches_any};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestStatus {
    Locked,
    InProgress,
    ReadyToClaim,
    Completed,
}

impl QuestStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Locked => "未解锁",
            Self::InProgress => "进行中",
            Self::ReadyToClaim => "可领取奖励",
            Self::Completed => "已完成",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestProgress {
    pub tracked_id: Option<String>,
    pub progress: BTreeMap<String, u32>,
    pub completed: BTreeSet<String>,
    pub rewarded: BTreeSet<String>,
}

pub fn is_unlocked(st: &QuestProgress, quests: &[Quest], qi: usize) -> bool {
    quests[qi].prerequisites.iter().all(|p| st.completed.contains(p))
}

pub fn status_of(st: &QuestProgress, quests: &[Quest], qi: usize) -> QuestStatus {
    let q = &quests[qi];
    if st.rewarded.contains(&q.id) {
        return QuestStatus::Completed;
    }
    if !is_unlocked(st, quests, qi) {
        return QuestStatus::Locked;
    }
    if st.completed.contains(&q.id) {
        return QuestStatus::ReadyToClaim;
    }
    QuestStatus::InProgress
}

pub fn current_count(st: &QuestProgress, q: &Quest) -> u32 {
    st.progress.get(&q.id).copied().unwrap_or(0).min(q.objective.count)
}

/// 第一个已解锁且未完成的任务下标；没有则为 None。
pub fn first_trackable(st: &QuestProgress, quests: &[Quest]) -> Option<usize> {
    (0..quests.len()).find(|&qi| !st.completed.contains(&quests[qi].id) && is_unlocked(st, quests, qi))
}

/// 数据清理：剔除未知 id、把已完成任务计数补满、清理孤儿领奖记录、失效 tracked 置为 None。
/// 注意：这里**不会**把 `tracked_id=None` 自动改成某个任务——玩家主动 untrack 后必须保持无追踪（HUD 不画）。
pub fn normalize(st: &mut QuestProgress, catalog: &QuestCatalog) {
    let valid: BTreeSet<&str> = catalog.quests.iter().map(|q| q.id.as_str()).collect();
    st.progress.retain(|k, _| valid.contains(k.as_str()));
    st.completed.retain(|k| valid.contains(k.as_str()));
    st.rewarded.retain(|k| valid.contains(k.as_str()) && st.completed.contains(k));

    for (qi, q) in catalog.quests.iter().enumerate() {
        if st.completed.contains(&q.id) {
            st.progress.insert(q.id.clone(), q.objective.count);
        } else {
            if let Some(v) = st.progress.get_mut(&q.id) {
                *v = (*v).min(q.objective.count);
            }
            if !is_unlocked(st, &catalog.quests, qi) {
                st.progress.remove(&q.id);
            }
        }
    }

    let tracked_ok = st
        .tracked_id
        .as_deref()
        .and_then(|tid| catalog.find(tid))
        .map(|qi| !st.completed.contains(&catalog.quests[qi].id) && is_unlocked(st, &catalog.quests, qi))
        .unwrap_or(false);
    if !tracked_ok {
        st.tracked_id = None;
    }
}

pub fn set_tracked(st: &mut QuestProgress, catalog: &QuestCatalog, raw_id: Option<&str>) -> Result<(), String> {
    match raw_id.map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            st.tracked_id = None;
            Ok(())
        }
        Some(raw) => {
            let Some(qi) = catalog.find(raw) else {
                return Err(format!("未知任务 id: {raw}"));
            };
            let q = &catalog.quests[qi];
            if !is_unlocked(st, &catalog.quests, qi) {
                return Err(format!("任务「{}」尚未解锁，前置未完成", q.title));
            }
            if st.completed.contains(&q.id) {
                return Err(format!("任务「{}」已完成，无需追踪", q.title));
            }
            st.tracked_id = Some(q.id.clone());
            Ok(())
        }
    }
}

pub fn untrack(st: &mut QuestProgress) {
    st.tracked_id = None;
}

/// 目标事件推进（仅服务端调用）。`candidates` 含本次事件命中的普通 id 与 `#namespace:tag` 标签。
pub fn advance(
    st: &mut QuestProgress,
    catalog: &QuestCatalog,
    kind: ObjType,
    candidates: &BTreeSet<String>,
    amount: u32,
) -> bool {
    if amount == 0 {
        return false;
    }
    let mut changed = false;
    for (qi, q) in catalog.quests.iter().enumerate() {
        if q.objective.kind != kind || st.completed.contains(&q.id) {
            continue;
        }
        if !is_unlocked(st, &catalog.quests, qi) {
            continue;
        }
        if !target_matches_any(&q.objective.target, candidates) {
            continue;
        }
        let entry = st.progress.entry(q.id.clone()).or_insert(0);
        let next = entry.saturating_add(amount).min(q.objective.count);
        if next != *entry {
            *entry = next;
            changed = true;
        }
        if next >= q.objective.count {
            st.completed.insert(q.id.clone());
            if st.tracked_id.as_deref() == Some(q.id.as_str()) {
                st.tracked_id = first_trackable(st, &catalog.quests)
                    .map(|next_qi| catalog.quests[next_qi].id.clone());
            }
            changed = true;
        }
    }
    if changed {
        normalize(st, catalog);
    }
    changed
}

pub fn can_claim(st: &mut QuestProgress, catalog: &QuestCatalog, raw_id: &str) -> Result<usize, String> {
    let Some(qi) = catalog.find(raw_id) else {
        return Err(format!("未知任务 id: {raw_id}"));
    };
    let q = &catalog.quests[qi];
    if st.rewarded.contains(&q.id) {
        return Err(format!("任务「{}」的奖励已经领取过了", q.title));
    }
    if !is_unlocked(st, &catalog.quests, qi) {
        return Err(format!("任务「{}」尚未解锁", q.title));
    }
    if !st.completed.contains(&q.id) || current_count(st, q) < q.objective.count {
        return Err(format!("任务「{}」目标尚未达成", q.title));
    }
    Ok(qi)
}

pub fn mark_claimed(st: &mut QuestProgress, catalog: &QuestCatalog, qi: usize) {
    let qid = catalog.quests[qi].id.clone();
    st.rewarded.insert(qid);
    if st.tracked_id.as_deref().map(|t| t == catalog.quests[qi].id).unwrap_or(true) {
        st.tracked_id = first_trackable(st, &catalog.quests).map(|next_qi| catalog.quests[next_qi].id.clone());
    }
}

// ============================================================================
// NBT 编解码（AttachmentCodec 与 AttachmentSyncCodec 共用同一实现）
// ============================================================================

const FORMAT_VERSION: i32 = 1;

fn tag_str(s: &str) -> Tag {
    Tag::String(s.into())
}

fn get_string(c: &Compound, key: &str) -> Option<String> {
    match c.get(&key.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    }
}

pub fn to_compound(st: &QuestProgress, catalog: &QuestCatalog) -> Compound {
    let mut normalized = st.clone();
    normalize(&mut normalized, catalog);

    let entries: Vec<Tag> = normalized
        .progress
        .iter()
        .map(|(id, n)| {
            Tag::compound([
                ("id", tag_str(id)),
                ("n", Tag::Int((*n).min(i32::MAX as u32) as i32)),
            ])
        })
        .collect();
    let completed: Vec<Tag> = normalized.completed.iter().map(|s| tag_str(s)).collect();
    let rewarded: Vec<Tag> = normalized.rewarded.iter().map(|s| tag_str(s)).collect();
    let tracked = normalized.tracked_id.unwrap_or_default();

    Compound::from([
        ("v".into(), Tag::Int(FORMAT_VERSION)),
        ("tracked_id".into(), tag_str(&tracked)),
        ("progress".into(), Tag::List(entries)),
        ("completed".into(), Tag::List(completed)),
        ("rewarded".into(), Tag::List(rewarded)),
    ])
}

pub fn from_compound(c: &Compound, catalog: &QuestCatalog) -> QuestProgress {
    let mut st = QuestProgress::default();
    let tracked = canon_id(&get_string(c, "tracked_id").unwrap_or_default());
    if !tracked.is_empty() {
        st.tracked_id = Some(tracked);
    }

    if let Some(Tag::List(items)) = c.get(&"progress".into()) {
        for item in items {
            if let Tag::Compound(ec) = item {
                let Some(raw_id) = get_string(ec, "id") else { continue };
                let id = canon_id(&raw_id);
                let n = match ec.get(&"n".into()) {
                    Some(Tag::Int(v)) if *v > 0 => *v as u32,
                    Some(Tag::Long(v)) if *v > 0 => (*v).min(u32::MAX as i64) as u32,
                    _ => 0,
                };
                if n > 0 {
                    st.progress.entry(id).and_modify(|cur| *cur = (*cur).max(n)).or_insert(n);
                }
            }
        }
    }
    for key in ["completed", "rewarded"] {
        if let Some(Tag::List(items)) = c.get(&key.into()) {
            for item in items {
                if let Tag::String(s) = item {
                    let id = canon_id(&s.to_string_lossy());
                    if !id.is_empty() {
                        if key == "completed" {
                            st.completed.insert(id);
                        } else {
                            st.rewarded.insert(id);
                        }
                    }
                }
            }
        }
    }
    normalize(&mut st, catalog);
    st
}

pub fn encode_disk(st: &QuestProgress, cx: &CodecContext) -> Result<Option<Compound>, AttachmentError> {
    let _ = cx;
    Ok(Some(to_compound(st, crate::quest_def::catalog())))
}

pub fn decode_disk(c: &Compound, cx: &CodecContext) -> Result<QuestProgress, AttachmentError> {
    let _ = cx;
    Ok(from_compound(c, crate::quest_def::catalog()))
}

pub fn encode_sync(st: &QuestProgress, cx: &CodecContext, _initial: bool) -> Result<Option<Compound>, AttachmentError> {
    encode_disk(st, cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quest_def::build_catalog;

    fn cat() -> QuestCatalog {
        build_catalog(&[
            ("1.json", r##"{"id":"questcore:a","title":"A","objective":{"type":"craft","target":"#minecraft:planks","count":4},"prerequisites":[],"reward":{"type":"item","item":"minecraft:torch","count":4}}"##),
            ("2.json", r##"{"id":"questcore:b","title":"B","objective":{"type":"break","target":"minecraft:stone","count":10},"prerequisites":["questcore:a"],"reward":{"type":"xp","count":20}}"##),
            ("3.json", r##"{"id":"questcore:c","title":"C","objective":{"type":"kill","target":"minecraft:zombie","count":3},"prerequisites":["questcore:a"],"reward":{"type":"xp","count":10}}"##),
        ])
    }

    fn planks_tags() -> BTreeSet<String> {
        BTreeSet::from(["minecraft:oak_planks".to_string(), "#minecraft:planks".to_string()])
    }

    #[test]
    fn locked_quests_do_not_gain_progress_and_unlock_after_prereq() {
        let c = cat();
        let mut st = QuestProgress::default();
        assert!(!advance(&mut st, &c, ObjType::Break, &BTreeSet::from(["minecraft:stone".into()]), 5));
        assert_eq!(status_of(&st, &c.quests, 1), QuestStatus::Locked);

        let tags = planks_tags();
        assert!(advance(&mut st, &c, ObjType::Craft, &tags, 2));
        assert!(advance(&mut st, &c, ObjType::Craft, &tags, 1));
        assert_eq!(current_count(&st, &c.quests[0]), 3);
        assert!(advance(&mut st, &c, ObjType::Craft, &tags, 10));
        assert_eq!(current_count(&st, &c.quests[0]), 4);
        assert_eq!(status_of(&st, &c.quests, 0), QuestStatus::ReadyToClaim);
        assert_eq!(status_of(&st, &c.quests, 1), QuestStatus::InProgress);
        assert_eq!(status_of(&st, &c.quests, 2), QuestStatus::InProgress);
    }

    #[test]
    fn claim_rejects_unfinished_and_duplicate_and_independent_maps() {
        let c = cat();
        let mut st = QuestProgress::default();
        assert!(can_claim(&mut st, &c, "questcore:a").is_err());
        advance(&mut st, &c, ObjType::Craft, &planks_tags(), 4);
        st.tracked_id = Some("questcore:a".to_string());
        assert_eq!(can_claim(&mut st, &c, "questcore:a"), Ok(0));
        mark_claimed(&mut st, &c, 0);
        assert_eq!(status_of(&st, &c.quests, 0), QuestStatus::Completed);
        assert!(can_claim(&mut st, &c, "questcore:a").is_err());

        advance(&mut st, &c, ObjType::Break, &BTreeSet::from(["minecraft:stone".into()]), 3);
        advance(&mut st, &c, ObjType::Kill, &BTreeSet::from(["minecraft:zombie".into()]), 1);
        assert_eq!(st.progress.get("questcore:b"), Some(&3));
        assert_eq!(st.progress.get("questcore:c"), Some(&1));

        untrack(&mut st);
        assert!(st.tracked_id.is_none());
    }

    #[test]
    fn nbt_roundtrip_preserves_every_field() {
        let c = cat();
        let st = QuestProgress {
            tracked_id: Some("questcore:b".into()),
            progress: BTreeMap::from([
                ("questcore:a".into(), 4),
                ("questcore:b".into(), 6),
            ]),
            completed: BTreeSet::from(["questcore:a".into()]),
            rewarded: BTreeSet::from(["questcore:a".into()]),
        };
        let comp = to_compound(&st, &c);
        let back = from_compound(&comp, &c);
        assert_eq!(back, st);
        assert_eq!(back.tracked_id.as_deref(), Some("questcore:b"));
    }
}
