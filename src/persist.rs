//! `PlayerQuestState` 的 NBT 显式字段编解码（持久化与同步共用，字段完全一致）+ v1 字节流迁移。
//!
//! v2 NBT 结构（`AttachmentCodec` 与 `AttachmentSyncCodec` 共用 `to_compound` / `from_compound`）：
//! - `v`: Int = 2
//! - `completed`: List<String> —— 已完成任务的**规范化 id**（唯一事实源）
//! - `unlocked`: List<String> —— 当前已解锁但未完成任务的规范化 id（派生信息，解码时按前置实时重算）
//! - `tracked_id`: String —— 当前显式追踪任务的规范化 id（未追踪为 `""`）
//! - `cur`: List<Compound> —— 每个未完成且有进度任务的 `{ id, current: List<Int>, target: List<Int> }`
//!
//! 解码时全部通过 `find_quest`（内部 `canon_id`）按 **id** 还原任务下标，不依赖数组顺序；
//! 同时识别 Phase 1 老存档的 `v=1, trk, dat` 格式并自动迁移到内存模型（下次保存即为 v2）。

use crate::engine;
use crate::quest::{canon_id, find_quest, QuestDef};
use crate::state::{PlayerQuestState, QuestProgress};
use mod_api::{CodecContext, Compound, Tag};

pub const FORMAT_VERSION: i32 = 2;

#[cfg(test)]
fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

#[cfg(test)]
fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// v1 紧凑字节流编码（保留用于兼容解码测试）。
#[cfg(test)]
pub fn encode_bytes(st: &PlayerQuestState) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + st.progress.len() * 16);
    push_u16(&mut out, st.done.len().min(u16::MAX as usize) as u16);
    for &w in st.done.iter().take(u16::MAX as usize) {
        push_u32(&mut out, w);
    }
    push_u16(&mut out, st.progress.len().min(u16::MAX as usize) as u16);
    for p in st.progress.iter().take(u16::MAX as usize) {
        push_u16(&mut out, p.quest);
        out.push(p.counts.len().min(255) as u8);
        for &c in p.counts.iter().take(255) {
            push_u32(&mut out, c);
        }
    }
    out
}

/// v1 紧凑字节流解码。
pub fn decode_bytes(bytes: &[u8], tracked: u16) -> Option<PlayerQuestState> {
    if bytes.len() < 2 {
        return None;
    }
    let mut pos = 0usize;
    let take_u16 = |pos: &mut usize| -> Option<u16> {
        if *pos + 2 > bytes.len() {
            return None;
        }
        let v = u16::from_le_bytes([bytes[*pos], bytes[*pos + 1]]);
        *pos += 2;
        Some(v)
    };
    let take_u32 = |pos: &mut usize| -> Option<u32> {
        if *pos + 4 > bytes.len() {
            return None;
        }
        let v = u32::from_le_bytes([bytes[*pos], bytes[*pos + 1], bytes[*pos + 2], bytes[*pos + 3]]);
        *pos += 4;
        Some(v)
    };
    let words = take_u16(&mut pos)? as usize;
    if words > 4096 {
        return None;
    }
    let mut done = Vec::with_capacity(words);
    for _ in 0..words {
        done.push(take_u32(&mut pos)?);
    }
    let n_prog = take_u16(&mut pos)? as usize;
    if n_prog > 4096 {
        return None;
    }
    let mut progress = Vec::with_capacity(n_prog);
    for _ in 0..n_prog {
        let quest = take_u16(&mut pos)?;
        let n = *bytes.get(pos)? as usize;
        pos += 1;
        let mut counts = Vec::with_capacity(n);
        for _ in 0..n {
            counts.push(take_u32(&mut pos)?);
        }
        progress.push(QuestProgress { quest, counts });
    }
    Some(PlayerQuestState { tracked, done, progress })
}

fn tag_int_list(vals: impl IntoIterator<Item = i32>) -> Tag {
    Tag::List(vals.into_iter().map(Tag::Int).collect())
}

fn tag_str_list(vals: impl IntoIterator<Item = String>) -> Tag {
    Tag::List(vals.into_iter().map(|s| Tag::String((&s[..]).into())).collect())
}

fn get_int(c: &Compound, k: &str) -> Option<i32> {
    match c.get(&k.into()) {
        Some(Tag::Int(n)) => Some(*n),
        _ => None,
    }
}

fn get_str(c: &Compound, k: &str) -> Option<String> {
    match c.get(&k.into()) {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    }
}

fn get_int_list(c: &Compound, k: &str) -> Vec<i32> {
    match c.get(&k.into()) {
        Some(Tag::List(items)) => items
            .iter()
            .map(|t| match t {
                Tag::Int(n) => *n,
                Tag::Long(n) => (*n).clamp(0, i32::MAX as i64) as i32,
                _ => 0,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn get_str_list(c: &Compound, k: &str) -> Vec<String> {
    match c.get(&k.into()) {
        Some(Tag::List(items)) => items
            .iter()
            .filter_map(|t| match t {
                Tag::String(s) => Some(s.to_string_lossy()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// 编码成显式 v2 Compound（`AttachmentCodec` 与 `AttachmentSyncCodec` 共用，保证两端字段一致）。
pub fn to_compound(st: &PlayerQuestState, quests: &[QuestDef]) -> Compound {
    let completed = st.completed_ids(quests);
    let unlocked = engine::unlocked_ids(st, quests);
    let tracked_id = st.tracked_id(quests).unwrap_or_default();

    let mut cur_items: Vec<Tag> = Vec::new();
    for (qi, q) in quests.iter().enumerate() {
        if st.is_done(qi) {
            continue;
        }
        let Some(counts) = st.counts_of(qi) else { continue };
        if counts.iter().all(|&c| c == 0) {
            continue;
        }
        let current: Vec<i32> = q
            .objectives
            .iter()
            .enumerate()
            .map(|(oi, o)| counts.get(oi).copied().unwrap_or(0).min(o.count) as i32)
            .collect();
        let target: Vec<i32> = q.objectives.iter().map(|o| o.count as i32).collect();
        cur_items.push(Tag::compound([
            ("id", Tag::String(canon_id(q.id).as_str().into())),
            ("current", tag_int_list(current)),
            ("target", tag_int_list(target)),
        ]));
    }

    // 顶层聚合的 current/target：与 tracked_id 对应（HUD 主显示行），方便外部工具直接读取；
    // 每任务明细存在 `cur` 列表中，解码优先读 `cur`，缺失时回落顶层聚合。
    let mut agg_current: Vec<i32> = Vec::new();
    let mut agg_target: Vec<i32> = Vec::new();
    if let Some(tqi) = find_quest(quests, &tracked_id) {
        let q = &quests[tqi];
        for (oi, o) in q.objectives.iter().enumerate() {
            agg_current.push(st.current_of(tqi, oi).min(o.count) as i32);
            agg_target.push(o.count as i32);
        }
    }

    [
        ("v".into(), Tag::Int(FORMAT_VERSION)),
        ("completed".into(), tag_str_list(completed)),
        ("unlocked".into(), tag_str_list(unlocked)),
        ("tracked_id".into(), Tag::String(tracked_id.as_str().into())),
        ("current".into(), tag_int_list(agg_current)),
        ("target".into(), tag_int_list(agg_target)),
        ("cur".into(), Tag::List(cur_items)),
    ]
    .into()
}

/// 从 Compound 解码：优先 v2 显式 id 字段；若是 v1（`v=1` 或只有 `dat`）自动按字节格式迁移。
pub fn from_compound(c: &Compound, quests: &[QuestDef]) -> Option<PlayerQuestState> {
    let v = get_int(c, "v").unwrap_or(1);
    let has_v2 = v >= 2 || c.get(&"completed".into()).is_some();

    if !has_v2 {
        // v1 迁移：老存档里已经完成的 done 位图和 trk 完整保留
        let trk = get_int(c, "trk").unwrap_or(0).clamp(0, i32::from(u16::MAX)) as u16;
        let bytes = match c.get(&"dat".into()) {
            Some(Tag::ByteArray(b)) => b.clone(),
            _ => Vec::new(),
        };
        let mut st = if bytes.is_empty() {
            PlayerQuestState { tracked: trk, done: Vec::new(), progress: Vec::new() }
        } else {
            decode_bytes(&bytes, trk)?
        };
        st.trim_to(quests.len());
        // 旧存档若追踪着已完成或锁定的任务，交给 ensure_valid_tracking_in 修正
        engine::ensure_valid_tracking_in(&mut st, quests);
        return Some(st);
    }

    let mut st = PlayerQuestState::default();
    for raw_id in get_str_list(c, "completed") {
        if let Some(qi) = find_quest(quests, &canon_id(&raw_id)) {
            st.mark_done(qi);
        }
    }
    let cur_tag = match c.get(&"cur".into()) {
        Some(Tag::List(items)) => items.clone(),
        _ => Vec::new(),
    };
    for entry in cur_tag {
        let Tag::Compound(ec) = entry else { continue };
        let Some(id) = get_str(&ec, "id") else { continue };
        let Some(qi) = find_quest(quests, &canon_id(&id)) else { continue };
        if st.is_done(qi) {
            continue;
        }
        let current = get_int_list(&ec, "current");
        let counts: Vec<u32> = current.into_iter().map(|n| n.max(0) as u32).collect();
        st.set_progress_by_id(quests, &id, counts);
    }

    let trk = get_str(c, "tracked_id").unwrap_or_default();
    st.set_tracked_id(quests, if trk.trim().is_empty() { None } else { Some(&trk) });
    engine::ensure_valid_tracking_in(&mut st, quests);
    Some(st)
}

// 供单元测试直接以函数指针形式构造 `AttachmentCodec` / `AttachmentSyncCodec`（与 `register` 里一致）。
pub fn encode_for_codec(st: &PlayerQuestState, _cx: &CodecContext) -> Result<Option<Compound>, mod_api::AttachmentError> {
    Ok(Some(to_compound(st, crate::engine::quests())))
}

pub fn decode_for_codec(c: &Compound, _cx: &CodecContext) -> Result<PlayerQuestState, mod_api::AttachmentError> {
    from_compound(c, crate::engine::quests()).ok_or(mod_api::AttachmentError::Decode)
}

pub fn sync_encode_for_codec(
    st: &PlayerQuestState,
    cx: &CodecContext,
    _initial: bool,
) -> Result<Option<Compound>, mod_api::AttachmentError> {
    encode_for_codec(st, cx)
}
