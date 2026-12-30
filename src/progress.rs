//! 玩家独立任务进度模型、拓扑状态机与 NBT 持久化/同步编码。
//!
//! 不变量（服务端 `normalize` 后恒成立，客户端只读同步副本绝不自行推断）：
//! 1. `completed` 中任何任务的所有 `prerequisites` 也必须在 `completed` 中（拓扑闭合）。
//!    存档里出现「有子无父」等矛盾项时，按拓扑序回退该矛盾项及其依赖链（保留合法完成项）。
//! 2. 任务已解锁 ⟺ 其 `prerequisites` 全部在修复后的 `completed` 中（状态判断永远先看是否解锁）。
//! 3. 未解锁任务（不在 `completed` 且未解锁）进度强制归 0；已完成任务进度恒为 `count`。
//! 4. `rewarded` 只保留在 `completed` 中的任务，防止未完成任务领奖。
//! 5. `tracked_id` 为 `Some` 但指向不存在/未解锁/已完成任务时，自动改选第一个可追踪任务（没有则为 `None`）；
//!    玩家主动 `untrack` 产生的 `None` 保持不变（HUD 不画）。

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
    /// 首次进世界是否已发过《任务手册》（只发一次，不因每次重进而重复）。
    pub book_given: bool,
    pub progress: BTreeMap<String, u32>,
    pub completed: BTreeSet<String>,
    pub rewarded: BTreeSet<String>,
    /// 「入睡」类任务的防重复记录：任务 id -> 最近一次计数时的天数（`day_time / 24000`）。
    /// 同一天内只计一次，防止改时间/反复起床刷进度。
    pub sleep_day: BTreeMap<String, i64>,
    /// 服务端计算并随附件同步/落盘下发的只读视图：任务 id -> (状态码, 当前进度)。
    /// 状态码：0=Locked(未解锁) 1=InProgress(进行中) 2=ReadyToClaim(可领取) 3=Completed(已完成已领)。
    /// 客户端 UI 只读本字段，绝不自行用 prerequisites 推导状态。
    pub synced_view: BTreeMap<String, (u8, u32)>,
}

/// 仅检查直接前置是否都在给定的已完成集合中。
fn prereqs_all_done(q: &Quest, done: &BTreeSet<String>) -> bool {
    q.prerequisites.iter().all(|p| done.contains(p))
}

/// 是否已解锁。若任务自身已在 `completed`（且经过 normalize 闭合校验）也视为已解锁。
pub fn is_unlocked(st: &QuestProgress, quests: &[Quest], qi: usize) -> bool {
    let q = &quests[qi];
    st.completed.contains(&q.id) || prereqs_all_done(q, &st.completed)
}

/// 任务展示状态：永远先判是否完成/领奖，再判是否解锁——未解锁时绝不返回“进行中/可领取”，
/// 配合 `current_count`（未解锁恒为 0）保证不会出现“10/10 [未解锁]”。
pub fn status_of(st: &QuestProgress, quests: &[Quest], qi: usize) -> QuestStatus {
    let q = &quests[qi];
    if st.completed.contains(&q.id) {
        if st.rewarded.contains(&q.id) {
            QuestStatus::Completed
        } else {
            QuestStatus::ReadyToClaim
        }
    } else if !prereqs_all_done(q, &st.completed) {
        QuestStatus::Locked
    } else {
        QuestStatus::InProgress
    }
}

pub fn status_code(status: QuestStatus) -> u8 {
    match status {
        QuestStatus::Locked => 0,
        QuestStatus::InProgress => 1,
        QuestStatus::ReadyToClaim => 2,
        QuestStatus::Completed => 3,
    }
}

pub fn status_from_code(code: u8) -> QuestStatus {
    match code {
        0 => QuestStatus::Locked,
        2 => QuestStatus::ReadyToClaim,
        3 => QuestStatus::Completed,
        _ => QuestStatus::InProgress,
    }
}

/// 刷新服务端下发的只读视图（写回 normalized 后的真实状态与进度）。
pub fn refresh_synced_view(st: &mut QuestProgress, catalog: &QuestCatalog) {
    st.synced_view.clear();
    for (qi, q) in catalog.quests.iter().enumerate() {
        let status = status_of(st, &catalog.quests, qi);
        let cur = current_count(st, q);
        st.synced_view.insert(q.id.clone(), (status_code(status), cur));
    }
}

/// 当前展示进度：未解锁且未完成的任务强制显示 0（即使调用方传入未 normalize 的对象也防御住）。
pub fn current_count(st: &QuestProgress, q: &Quest) -> u32 {
    if st.completed.contains(&q.id) {
        return q.objective.count;
    }
    if !prereqs_all_done(q, &st.completed) {
        return 0;
    }
    st.progress.get(&q.id).copied().unwrap_or(0).min(q.objective.count)
}

/// 第一个已解锁且未完成的任务下标；没有则为 None。
pub fn first_trackable(st: &QuestProgress, quests: &[Quest]) -> Option<usize> {
    (0..quests.len()).find(|&qi| !st.completed.contains(&quests[qi].id) && prereqs_all_done(&quests[qi], &st.completed))
}

/// 拓扑重算与脏数据修复（幂等：`normalize(normalize(x)) == normalize(x)`）。
/// 返回是否对输入 `st` 做了修改（供服务端判断是否需要写回并 sync）。
pub fn normalize(st: &mut QuestProgress, catalog: &QuestCatalog) -> bool {
    let before_progress = st.progress.clone();
    let before_core = (
        st.tracked_id.clone(),
        st.progress.clone(),
        st.completed.clone(),
        st.rewarded.clone(),
        st.sleep_day.clone(),
    );
    let quests = &catalog.quests;
    let n = quests.len();

    let valid: BTreeSet<&str> = quests.iter().map(|q| q.id.as_str()).collect();
    st.progress.retain(|k, v| valid.contains(k.as_str()) && *v > 0);
    st.completed.retain(|k| valid.contains(k.as_str()));
    // sleep_day 只保留存在的「入睡」任务，避免脏 key 无限增长
    st.sleep_day.retain(|k, _| {
        valid.contains(k.as_str())
            && catalog
                .find(k)
                .map(|qi| quests[qi].objective.kind == ObjType::Sleep)
                .unwrap_or(false)
    });

    // 1) 按拓扑序（前置先处理）计算合法的 completed：只有前置全部合法完成时才承认 completed。
    //    catalog 构建时已剔除循环依赖与未知前置，这里仍做 Kahn 拓扑遍历防御一切输入顺序。
    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut visited: Vec<bool> = vec![false; n];
    let mut ordered_indices: Vec<usize> = Vec::with_capacity(n);

    loop {
        let mut progressed = false;
        for qi in 0..n {
            if visited[qi] {
                continue;
            }
            if quests[qi].prerequisites.iter().all(|p| {
                // 前置既存在（catalog 保证），又已经在拓扑序列里处理过
                catalog.find(p).map(|pi| visited[pi]).unwrap_or(false)
            }) {
                visited[qi] = true;
                ordered_indices.push(qi);
                let q = &quests[qi];
                if st.completed.contains(&q.id) && prereqs_all_done(q, &done) {
                    done.insert(q.id.clone());
                }
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    // 理论兜底：若还有未处理项（不应发生），也按顺序检查其前置
    for qi in 0..n {
        if !ordered_indices.contains(&qi) {
            ordered_indices.push(qi);
            let q = &quests[qi];
            if st.completed.contains(&q.id) && prereqs_all_done(q, &done) {
                done.insert(q.id.clone());
            }
        }
    }

    st.completed = done;

    // 2) 按解锁状态清洗进度：已完成恒满，未解锁归 0，已解锁未完成截断到 [1..count]
    st.progress.clear();
    for qi in &ordered_indices {
        let q = &quests[*qi];
        if st.completed.contains(&q.id) {
            continue;
        }
        if prereqs_all_done(q, &st.completed) {
            if let Some(v) = before_progress.get(&q.id).copied() {
                let v = v.min(q.objective.count);
                if v > 0 {
                    st.progress.insert(q.id.clone(), v);
                }
            }
        }
    }

    // 3) rewarded 只能属于合法 completed
    st.rewarded.retain(|k| st.completed.contains(k));

    // 4) tracked_id：Some 但不可用（不存在/未解锁/已完成）时自动改选首个可追踪任务
    if let Some(tid) = st.tracked_id.as_deref() {
        let usable = catalog
            .find(tid)
            .map(|qi| {
                !st.completed.contains(&quests[qi].id) && prereqs_all_done(&quests[qi], &st.completed)
            })
            .unwrap_or(false);
        if !usable {
            st.tracked_id = first_trackable(st, quests).map(|qi| quests[qi].id.clone());
        } else {
            // 统一 canonical id 形式
            if let Some(qi) = catalog.find(tid) {
                st.tracked_id = Some(quests[qi].id.clone());
            }
        }
    }

    let after_core = (
        st.tracked_id.clone(),
        st.progress.clone(),
        st.completed.clone(),
        st.rewarded.clone(),
        st.sleep_day.clone(),
    );
    refresh_synced_view(st, catalog);
    after_core != before_core
}

pub fn set_tracked(st: &mut QuestProgress, catalog: &QuestCatalog, raw_id: Option<&str>) -> Result<(), String> {
    normalize(st, catalog);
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
/// 先把可能存在的旧脏状态拓扑修好，再只给「已解锁且未完成」的任务累加。
pub fn advance(
    st: &mut QuestProgress,
    catalog: &QuestCatalog,
    kind: ObjType,
    candidates: &BTreeSet<String>,
    amount: u32,
) -> bool {
    let fixed_dirty = normalize(st, catalog);
    if amount == 0 {
        return fixed_dirty;
    }
    let mut changed = fixed_dirty;
    let mut completed_now: Vec<String> = Vec::new();

    // 单次事件只推进当前已解锁的任务（完成父任务当次不解锁并连带推进子任务，语义清晰）
    for qi in 0..catalog.quests.len() {
        let q = &catalog.quests[qi];
        if q.objective.kind != kind || st.completed.contains(&q.id) {
            continue;
        }
        if !prereqs_all_done(q, &st.completed) {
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
            completed_now.push(q.id.clone());
            changed = true;
        }
    }
    if changed {
        if !completed_now.is_empty() {
            // 若当前追踪任务刚完成（或之前已不可追踪），切到下一个可追踪任务
            let cur_ok = st
                .tracked_id
                .as_deref()
                .and_then(|t| catalog.find(t))
                .map(|qi| !st.completed.contains(&catalog.quests[qi].id) && is_unlocked(st, &catalog.quests, qi))
                .unwrap_or(false);
            if !cur_ok {
                st.tracked_id = first_trackable(st, &catalog.quests).map(|qi| catalog.quests[qi].id.clone());
            }
        }
        // 任何进度或完成变化都刷新拓扑与下发视图，保证客户端同步包里的 status_view 为最新
        normalize(st, catalog);
        refresh_synced_view(st, catalog);
    }
    changed
}

/// 「入睡」事件推进（仅服务端调用）：`day` 是当前世界天数（`day_time / 24000`）。
/// 同一天内同一任务只计一次（防止反复起床 / 改时间刷进度）；
/// 只累加已解锁且未完成的入睡型任务。
pub fn advance_sleep(st: &mut QuestProgress, catalog: &QuestCatalog, day: i64) -> bool {
    let fixed_dirty = normalize(st, catalog);
    let mut changed = fixed_dirty;
    let mut completed_now: Vec<String> = Vec::new();
    // 入睡事件的候选 token：主世界（目标写 `minecraft:overworld` 或 `*` 都能命中）
    let candidates: BTreeSet<String> = BTreeSet::from(["minecraft:overworld".to_string()]);
    for qi in 0..catalog.quests.len() {
        let q = &catalog.quests[qi];
        if q.objective.kind != ObjType::Sleep || st.completed.contains(&q.id) {
            continue;
        }
        if !prereqs_all_done(q, &st.completed) {
            continue;
        }
        if !target_matches_any(&q.objective.target, &candidates) {
            continue;
        }
        if st.sleep_day.get(&q.id).copied() == Some(day) {
            continue;
        }
        st.sleep_day.insert(q.id.clone(), day);
        let entry = st.progress.entry(q.id.clone()).or_insert(0);
        let next = entry.saturating_add(1).min(q.objective.count);
        if next != *entry {
            *entry = next;
            changed = true;
        }
        if next >= q.objective.count {
            st.completed.insert(q.id.clone());
            completed_now.push(q.id.clone());
            changed = true;
        }
    }
    if changed {
        if !completed_now.is_empty() {
            let cur_ok = st
                .tracked_id
                .as_deref()
                .and_then(|t| catalog.find(t))
                .map(|qi| !st.completed.contains(&catalog.quests[qi].id) && is_unlocked(st, &catalog.quests, qi))
                .unwrap_or(false);
            if !cur_ok {
                st.tracked_id = first_trackable(st, &catalog.quests).map(|qi| catalog.quests[qi].id.clone());
            }
        }
        normalize(st, catalog);
        refresh_synced_view(st, catalog);
    }
    changed
}

/// 提交型任务：物品已由服务端校验并扣除后，直接标记目标达成。
/// 未解锁 / 已完成 / 非提交型任务返回 false（幂等，重复调用不改变任何东西）。
pub fn complete_submit(st: &mut QuestProgress, catalog: &QuestCatalog, qi: usize) -> bool {
    normalize(st, catalog);
    let Some(q) = catalog.quests.get(qi) else { return false };
    if q.objective.kind != ObjType::SubmitItem {
        return false;
    }
    if st.completed.contains(&q.id) || !prereqs_all_done(q, &st.completed) {
        return false;
    }
    st.progress.insert(q.id.clone(), q.objective.count);
    st.completed.insert(q.id.clone());
    normalize(st, catalog);
    refresh_synced_view(st, catalog);
    true
}

/// 提交型任务的校验：已解锁、未完成。返回 (下标, 需要的物品候选集, 需要数量)。
pub fn can_submit(
    st: &mut QuestProgress,
    catalog: &QuestCatalog,
    raw_id: &str,
) -> Result<usize, String> {
    normalize(st, catalog);
    let Some(qi) = catalog.find(raw_id) else {
        return Err(format!("未知任务 id: {raw_id}"));
    };
    let q = &catalog.quests[qi];
    if q.objective.kind != ObjType::SubmitItem {
        return Err(format!("任务「{}」不是提交物品型任务", q.title));
    }
    if st.completed.contains(&q.id) {
        return Err(format!("任务「{}」已经提交过了", q.title));
    }
    if !prereqs_all_done(q, &st.completed) {
        return Err(format!("任务「{}」尚未解锁", q.title));
    }
    Ok(qi)
}

pub fn can_claim(st: &mut QuestProgress, catalog: &QuestCatalog, raw_id: &str) -> Result<usize, String> {
    normalize(st, catalog);
    let Some(qi) = catalog.find(raw_id) else {
        return Err(format!("未知任务 id: {raw_id}"));
    };
    let q = &catalog.quests[qi];
    if st.rewarded.contains(&q.id) {
        return Err(format!("任务「{}」的奖励已经领取过了", q.title));
    }
    if status_of(st, &catalog.quests, qi) != QuestStatus::ReadyToClaim {
        if !is_unlocked(st, &catalog.quests, qi) {
            return Err(format!("任务「{}」尚未解锁", q.title));
        }
        return Err(format!("任务「{}」目标尚未达成", q.title));
    }
    Ok(qi)
}

pub fn mark_claimed(st: &mut QuestProgress, catalog: &QuestCatalog, qi: usize) {
    let qid = catalog.quests[qi].id.clone();
    if !st.completed.contains(&qid) {
        return;
    }
    st.rewarded.insert(qid);
    if st.tracked_id.as_deref().map(|t| t == catalog.quests[qi].id).unwrap_or(false) {
        st.tracked_id = first_trackable(st, &catalog.quests).map(|next_qi| catalog.quests[next_qi].id.clone());
    }
    normalize(st, catalog);
}

// ============================================================================
// NBT 编解码（AttachmentCodec 与 AttachmentSyncCodec 共用同一实现）
// ============================================================================

pub const FORMAT_VERSION: i32 = 3;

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
    // unlocked 字段仅供存档排查/显式阅读；权威判定始终以 completed + prerequisites 重算为准
    let unlocked: Vec<Tag> = catalog
        .quests
        .iter()
        .filter(|q| normalized.completed.contains(&q.id) || prereqs_all_done(q, &normalized.completed))
        .map(|q| tag_str(&q.id))
        .collect();
    let tracked = normalized.tracked_id.unwrap_or_default();

    let status_entries: Vec<Tag> = normalized
        .synced_view
        .iter()
        .map(|(id, (s, c))| {
            Tag::compound([
                ("id", tag_str(id)),
                ("s", Tag::Int(i32::from(*s))),
                ("c", Tag::Int((*c).min(i32::MAX as u32) as i32)),
            ])
        })
        .collect();

    let sleep_entries: Vec<Tag> = normalized
        .sleep_day
        .iter()
        .map(|(id, d)| {
            Tag::compound([("id", tag_str(id)), ("d", Tag::Long(*d))])
        })
        .collect();

    Compound::from([
        ("v".into(), Tag::Int(FORMAT_VERSION)),
        ("sleep_day".into(), Tag::List(sleep_entries)),
        ("book_given".into(), Tag::Int(if normalized.book_given { 1 } else { 0 })),
        ("tracked_id".into(), tag_str(&tracked)),
        ("progress".into(), Tag::List(entries)),
        ("completed".into(), Tag::List(completed)),
        ("rewarded".into(), Tag::List(rewarded)),
        ("unlocked".into(), Tag::List(unlocked)),
        ("status_view".into(), Tag::List(status_entries)),
    ])
}

fn read_tag_index(c: &Compound, key: &str) -> Option<usize> {
    match c.get(&key.into()) {
        Some(Tag::Int(v)) if *v >= 0 => Some(*v as usize),
        Some(Tag::Long(v)) if *v >= 0 => Some(*v as usize),
        Some(Tag::Short(v)) if *v >= 0 => Some(*v as usize),
        Some(Tag::Byte(v)) if *v >= 0 => Some(*v as usize),
        _ => None,
    }
}

fn read_tag_u32(c: &Compound, keys: &[&str]) -> Option<u32> {
    for key in keys {
        match c.get(&(*key).into()) {
            Some(Tag::Int(v)) if *v >= 0 => return Some(*v as u32),
            Some(Tag::Long(v)) if *v >= 0 => return Some((*v).min(u32::MAX as i64) as u32),
            Some(Tag::Short(v)) if *v >= 0 => return Some(*v as u32),
            Some(Tag::Byte(v)) if *v >= 0 => return Some(*v as u32),
            Some(Tag::Double(v)) if f64::from_bits(*v).is_finite() && f64::from_bits(*v) >= 0.0 => {
                return Some((f64::from_bits(*v) as u64).min(u32::MAX as u64) as u32);
            }
            Some(_) => return None, // 键存在但类型非法
            None => continue,
        }
    }
    None
}

/// 解码结果：`st` + 警告列表（由调用方写日志，纯逻辑便于单测）。
/// 绝不 panic；根结构无法识别时回退 `QuestProgress::default()` 并给出 WARN。
pub fn from_compound_checked(c: &Compound, catalog: &QuestCatalog) -> (QuestProgress, Vec<String>) {
    let mut warnings: Vec<String> = Vec::new();
    let mut st = QuestProgress::default();

    if let Some(b) = read_tag_u32(c, &["book_given"]) {
        st.book_given = b > 0;
    }
    if let Some(v) = read_tag_u32(c, &["v"]) {
        if v > FORMAT_VERSION as u32 {
            warnings.push(format!("存档进度格式版本 v{v} 高于当前支持的 v{FORMAT_VERSION}，将尽力迁移并 normalize"));
        }
    } else if c.get(&"v".into()).is_some() {
        warnings.push("存档进度字段 v 类型非法，按旧格式尽力解析后 normalize".to_string());
    }

    // tracked_id（兼容旧版纯数字下标 tracked）
    if let Some(tracked) = get_string(c, "tracked_id") {
        let cid = canon_id(&tracked);
        if !cid.is_empty() {
            st.tracked_id = Some(cid);
        }
    } else if c.get(&"tracked_id".into()).is_some() {
        warnings.push("存档字段 tracked_id 不是字符串，已忽略".to_string());
    } else if let Some(idx) = read_tag_index(c, "trk").or_else(|| read_tag_index(c, "tracked")) {
        if let Some(q) = catalog.quests.get(idx) {
            st.tracked_id = Some(q.id.clone());
            warnings.push(format!("从旧版数字下标 tracked/trk={idx} 迁移追踪任务为 {}", q.id));
        }
    }

    // completed / rewarded / unlocked（只采信 completed 和 rewarded；unlocked 只作参考日志，绝不直接信）
    for key in ["completed", "rewarded"] {
        match c.get(&key.into()) {
            None => {}
            Some(Tag::List(items)) => {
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
                    } else {
                        warnings.push(format!("字段 {key} 含有非字符串元素，已跳过该元素"));
                    }
                }
            }
            Some(_) => {
                warnings.push(format!("存档字段 {key} 不是列表，结构无法识别，已清空该字段回退"));
            }
        }
    }
    // 若存档存在 unlocked 列表但里面有非合法 id（脏数据），记录 WARN 说明不信任 unlocked
    if let Some(Tag::List(items)) = c.get(&"unlocked".into()) {
        for item in items {
            if let Tag::String(s) = item {
                let id = canon_id(&s.to_string_lossy());
                if !catalog.by_id.contains_key(&id) || !st.completed.contains(&id) {
                    // 这里只表示 unlocked 里的额外条目不会直接生效；具体未解锁判定在 normalize 后统一核对
                    let _ = id;
                }
            }
        }
    }

    // progress：支持 [{id,n}] / [{id,count}] 以及旧版纯数字列表（按 catalog 下标）
    match c.get(&"progress".into()) {
        None => {
            // 兼容更旧的 cur 列表 {id,current}
            if let Some(Tag::List(items)) = c.get(&"cur".into()) {
                for item in items {
                    if let Tag::Compound(ec) = item {
                        if let Some(raw_id) = get_string(ec, "id") {
                            let id = canon_id(&raw_id);
                            let n = read_tag_u32(ec, &["n", "current"]).unwrap_or(0);
                            if n > 0 && catalog.by_id.contains_key(&id) {
                                st.progress.entry(id).and_modify(|cur| *cur = (*cur).max(n)).or_insert(n);
                            }
                        }
                    }
                }
                warnings.push("从旧版 cur 字段迁移进度".to_string());
            }
        }
        Some(Tag::List(items)) => {
            let mut ok_any = false;
            let mut invalid_entries = 0usize;
            for (idx, item) in items.iter().enumerate() {
                match item {
                    Tag::Compound(ec) => {
                        if let Some(raw_id) = get_string(ec, "id") {
                            let id = canon_id(&raw_id);
                            if let Some(n) = read_tag_u32(ec, &["n", "count", "current"]) {
                                ok_any = true;
                                if n > 0 {
                                    st.progress.entry(id).and_modify(|cur| *cur = (*cur).max(n)).or_insert(n);
                                }
                            } else {
                                invalid_entries += 1;
                            }
                        } else {
                            invalid_entries += 1;
                        }
                    }
                    Tag::Int(v) if *v >= 0 => {
                        if let Some(q) = catalog.quests.get(idx) {
                            if *v > 0 {
                                st.progress.insert(q.id.clone(), *v as u32);
                            }
                        }
                        ok_any = true;
                    }
                    _ => {
                        invalid_entries += 1;
                    }
                }
            }
            if invalid_entries > 0 || (!ok_any && !items.is_empty()) {
                warnings.push(format!("progress 列表中有 {invalid_entries} 个元素结构无法识别，已跳过无效项并 normalize"));
            }
        }
        Some(_) => {
            warnings.push("存档字段 progress 不是列表，结构无法识别，已清空全部进度回退并 normalize".to_string());
        }
    }

    // sleep_day：任务 id -> 天数（Long）；缺字段（旧档）视为空，不报警
    if let Some(Tag::List(items)) = c.get(&"sleep_day".into()) {
        for item in items {
            if let Tag::Compound(ec) = item {
                if let Some(raw_id) = get_string(ec, "id") {
                    let id = canon_id(&raw_id);
                    let day = match ec.get(&"d".into()) {
                        Some(Tag::Long(v)) => Some(*v),
                        Some(Tag::Int(v)) => Some(i64::from(*v)),
                        _ => None,
                    };
                    if let Some(day) = day {
                        if catalog.by_id.contains_key(&id) {
                            st.sleep_day.insert(id, day);
                        }
                    } else {
                        warnings.push("sleep_day 条目缺少整数天数 d，已跳过".to_string());
                    }
                }
            }
        }
    } else if c.get(&"sleep_day".into()).is_some() {
        warnings.push("存档字段 sleep_day 不是列表，已忽略并重算".to_string());
    }

    // 额外防御：unlocked 里若存在非法任务 id 且不在 completed 中，仅记录一条 WARN（状态仍由 completed 决定）
    if let Some(Tag::List(items)) = c.get(&"unlocked".into()) {
        let mut bogus_unlocked = 0usize;
        for item in items {
            if let Tag::String(s) = item {
                let id = canon_id(&s.to_string_lossy());
                match catalog.find(&id) {
                    Some(qi) => {
                        let q = &catalog.quests[qi];
                        if !st.completed.contains(&q.id) && !prereqs_all_done(q, &st.completed) {
                            bogus_unlocked += 1;
                        }
                    }
                    None => bogus_unlocked += 1,
                }
            } else {
                bogus_unlocked += 1;
            }
        }
        if bogus_unlocked > 0 {
            warnings.push(format!("存档 unlocked 含 {bogus_unlocked} 个未满足前置/非法条目，已忽略 unlocked 并按 prerequisites+completed 重算解锁"));
        }
    }

    normalize(&mut st, catalog);
    // 优先采用服务端随包下发的 status_view（若存在且条目合法），保证客户端展示的就是服务端裁决结果
    if let Some(Tag::List(items)) = c.get(&"status_view".into()) {
        let mut view = BTreeMap::new();
        for item in items {
            if let Tag::Compound(ec) = item {
                if let Some(raw_id) = get_string(ec, "id") {
                    let id = canon_id(&raw_id);
                    if catalog.by_id.contains_key(&id) {
                        if let Some(sv) = read_tag_u32(ec, &["s"]) {
                            let cv = read_tag_u32(ec, &["c"]).unwrap_or(0);
                            if sv <= 3 {
                                view.insert(id, (sv as u8, cv));
                            }
                        }
                    }
                }
            }
        }
        if !view.is_empty() {
            // 防御：若下发 view 自身出现「未解锁但进度>0」等矛盾项，以本地已拓扑清洗的规则钳制显示值（不改判定语义，仅兜底异常包）
            for (_id, (sc, cv)) in view.iter_mut() {
                if *sc == 0 {
                    *cv = 0;
                }
            }
            st.synced_view = view;
        }
    }
    (st, warnings)
}

pub fn encode_disk(st: &QuestProgress, cx: &CodecContext) -> Result<Option<Compound>, AttachmentError> {
    let _ = cx;
    Ok(Some(to_compound(st, crate::quest_def::catalog())))
}

pub fn decode_disk(c: &Compound, cx: &CodecContext) -> Result<QuestProgress, AttachmentError> {
    let _ = cx;
    let (st, warnings) = from_compound_checked(c, crate::quest_def::catalog());
    for w in &warnings {
        log::warn!(target: "questcore", "progress attachment decode warning: {}", w);
    }
    if !warnings.is_empty() {
        log::warn!(target: "questcore", "progress attachment normalized after decode: progress={} completed={} rewarded={} tracked={:?}",
            st.progress.len(), st.completed.len(), st.rewarded.len(), st.tracked_id);
    }
    Ok(st)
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

    fn from_compound(c: &Compound, catalog: &QuestCatalog) -> QuestProgress {
        from_compound_checked(c, catalog).0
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
        assert_eq!(current_count(&st, &c.quests[1]), 0);

        let tags = planks_tags();
        assert!(advance(&mut st, &c, ObjType::Craft, &tags, 3));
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
        // 玩家主动 untrack 后 normalize 保持 None
        normalize(&mut st, &c);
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
            ..QuestProgress::default()
        };
        let mut st = st;
        normalize(&mut st, &c);
        let comp = to_compound(&st, &c);
        let back = from_compound(&comp, &c);
        assert_eq!(back, st);
        assert_eq!(back.tracked_id.as_deref(), Some("questcore:b"));
    }

    #[test]
    fn dirty_progress_on_locked_quest_is_zeroed_and_never_shown() {
        let c = cat();
        // 截图同型脏数据：completed 只有 b（缺 a），b 进度 10，rewarded 还标了未完成的 a
        let mut st = QuestProgress {
            tracked_id: Some("questcore:c".into()),
            progress: BTreeMap::from([
                ("questcore:b".into(), 10),
                ("questcore:c".into(), 2),
                ("ghost".into(), 5),
            ]),
            completed: BTreeSet::from(["questcore:b".into()]),
            rewarded: BTreeSet::from(["questcore:a".into(), "ghost".into()]),
            ..QuestProgress::default()
        };
        assert!(normalize(&mut st, &c));
        // 矛盾 completed(b) 被回退；a 无前置解锁中；b、c 均未解锁且进度为 0
        assert!(st.completed.is_empty());
        assert!(st.progress.is_empty());
        assert!(st.rewarded.is_empty());
        assert_eq!(current_count(&st, &c.quests[1]), 0);
        assert_eq!(status_of(&st, &c.quests, 1), QuestStatus::Locked);
        assert_eq!(status_of(&st, &c.quests, 2), QuestStatus::Locked);
        // tracked_id 原来指向未解锁的 c，自动改选首个可追踪任务 a
        assert_eq!(st.tracked_id.as_deref(), Some("questcore:a"));
        // 幂等
        assert!(!normalize(&mut st, &c));
    }

    #[test]
    fn contradictory_completed_chain_is_pruned_to_valid_prefix() {
        let c = cat();
        // a 真完成且已领；b、c 在 completed 中，而 b 之前进度只有 3（completed 已含 b，合法）
        let mut valid_then_bogus = QuestProgress {
            tracked_id: Some("questcore:missing".into()),
            progress: BTreeMap::new(),
            completed: BTreeSet::from(["questcore:a".into(), "questcore:b".into()]),
            rewarded: BTreeSet::from(["questcore:a".into()]),
            ..QuestProgress::default()
        };
        normalize(&mut valid_then_bogus, &c);
        // a、b 都有合法前置链（a 无前置）→ 合法完成保留
        assert_eq!(valid_then_bogus.completed, BTreeSet::from(["questcore:a".into(), "questcore:b".into()]));
        assert_eq!(status_of(&valid_then_bogus, &c.quests, 0), QuestStatus::Completed);
        assert_eq!(status_of(&valid_then_bogus, &c.quests, 1), QuestStatus::ReadyToClaim);
        // 原 tracked 已不存在 -> 自动选首个可追踪的 c
        assert_eq!(valid_then_bogus.tracked_id.as_deref(), Some("questcore:c"));
    }

    #[test]
    fn unlocked_field_is_never_trusted_and_bad_structure_falls_back() {
        let c = cat();
        let comp = Compound::from([
            ("v".into(), Tag::Int(2)),
            ("unlocked".into(), Tag::List(vec![tag_str("questcore:b"), tag_str("questcore:ghost")])),
            ("completed".into(), Tag::List(vec![tag_str("questcore:ghost")])),
            ("progress".into(), Tag::List(vec![tag_str("not a compound")])),
        ]);
        let (st, warnings) = from_compound_checked(&comp, &c);
        assert!(!warnings.is_empty());
        assert!(st.completed.is_empty());
        assert!(st.progress.is_empty());
        assert_eq!(status_of(&st, &c.quests, 1), QuestStatus::Locked);
        assert_eq!(current_count(&st, &c.quests[1]), 0);

        // progress 字段类型完全不可识别（字符串而非列表）→ 回退不崩溃
        let bad = Compound::from([
            ("v".into(), Tag::Int(1)),
            ("progress".into(), Tag::String("corrupted".into())),
            ("completed".into(), Tag::Int(42)),
        ]);
        let (st2, w2) = from_compound_checked(&bad, &c);
        assert!(w2.len() >= 2);
        let mut expect_default = QuestProgress::default();
        normalize(&mut expect_default, &c);
        assert_eq!(st2, expect_default);

        // 旧版纯数字 progress 数组 + 数字 trk 下标迁移
        let legacy = Compound::from([
            ("v".into(), Tag::Int(1)),
            ("trk".into(), Tag::Int(0)),
            ("progress".into(), Tag::List(vec![Tag::Int(2), Tag::Int(7), Tag::Int(3)])),
            ("completed".into(), Tag::List(vec![tag_str("questcore:a")])),
        ]);
        let (st3, w3) = from_compound_checked(&legacy, &c);
        assert!(!w3.is_empty());
        assert_eq!(current_count(&st3, &c.quests[1]), 7);
        assert_eq!(current_count(&st3, &c.quests[2]), 3);
        assert_eq!(status_of(&st3, &c.quests, 0), QuestStatus::ReadyToClaim);
        assert_eq!(status_of(&st3, &c.quests, 1), QuestStatus::InProgress);
    }

    #[test]
    fn fresh_state_and_death_copy_roundtrip_consistent() {
        let c = cat();
        let mut fresh = QuestProgress::default();
        // 全新初始：normalize 后 a 进行中，b/c 锁定且 0
        normalize(&mut fresh, &c);
        assert_eq!(status_of(&fresh, &c.quests, 0), QuestStatus::InProgress);
        assert_eq!(status_of(&fresh, &c.quests, 1), QuestStatus::Locked);
        assert_eq!(status_of(&fresh, &c.quests, 2), QuestStatus::Locked);
        assert_eq!(current_count(&fresh, &c.quests[1]), 0);
        assert_eq!(current_count(&fresh, &c.quests[2]), 0);

        // 模拟推进 + 退出重进（to_compound -> from_compound）
        advance(&mut fresh, &c, ObjType::Craft, &planks_tags(), 4);
        advance(&mut fresh, &c, ObjType::Break, &BTreeSet::from(["minecraft:stone".into()]), 6);
        fresh.tracked_id = Some("questcore:b".into());
        let relogged = from_compound(&to_compound(&fresh, &c), &c);
        assert_eq!(relogged, fresh);
        assert_eq!(relogged.tracked_id.as_deref(), Some("questcore:b"));

        // 模拟死亡保留（copy_on_death 克隆内存值再编码）
        let after_death = from_compound(&to_compound(&fresh, &c), &c);
        assert_eq!(after_death.progress.get("questcore:b"), Some(&6));
        assert!(after_death.completed.contains("questcore:a"));
        assert_eq!(status_of(&after_death, &c.quests, 2), QuestStatus::InProgress);
    }
}
