//! 玩家任务进度状态（纯数据，附件持久化 + sync + copy_on_death）。
//!
//! 内部索引仍用 `u16` 紧凑存储（`tracked = 任务下标 + 1`），但：
//! - 所有对外读写 `tracked_id` 的接口返回/接收**规范化完整任务 id**（`questcore:xxx`）；
//! - NBT 持久化与同步显式写出 `completed`（已完成规范 id 列表）、`unlocked`（已解锁未完成规范 id 列表）、
//!   `tracked_id`（规范 id 或空串）、`cur`（每项含 `id` + `current` 数组 + `target` 目标值数组），
//!   反序列化时**以 `id` 而非数组下标还原**，调整 JSON 顺序/插入新任务也不会错位。

use crate::quest::{canon_id, find_quest, QuestDef};

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct QuestProgress {
    pub quest: u16,
    pub counts: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PlayerQuestState {
    /// 0 = 未显式追踪；否则为 `quest_index + 1`。对外统一通过 `tracked_id()` / `set_tracked_id()` 访问。
    pub tracked: u16,
    /// 已完成任务位图。
    pub done: Vec<u32>,
    /// 未完成任务的当前各目标进度（已完成任务的 progress 会被立即清除）。
    pub progress: Vec<QuestProgress>,
}

impl PlayerQuestState {
    pub fn is_done(&self, qi: usize) -> bool {
        let word = qi / 32;
        let bit = qi % 32;
        self.done.get(word).map(|w| (w & (1u32 << bit)) != 0).unwrap_or(false)
    }

    pub fn mark_done(&mut self, qi: usize) {
        let word = qi / 32;
        let bit = qi % 32;
        if self.done.len() <= word {
            self.done.resize(word + 1, 0);
        }
        self.done[word] |= 1u32 << bit;
        self.progress.retain(|p| usize::from(p.quest) != qi);
    }

    pub fn tracked_index(&self) -> Option<usize> {
        if self.tracked == 0 {
            None
        } else {
            Some(usize::from(self.tracked - 1))
        }
    }

    pub fn set_tracked(&mut self, qi: Option<usize>) -> bool {
        let want = qi.map(|i| (i + 1) as u16).unwrap_or(0);
        if self.tracked != want {
            self.tracked = want;
            true
        } else {
            false
        }
    }

    /// 规范化追踪任务 id（`canon_id` 统一处理，无追踪时 None）。
    pub fn tracked_id(&self, quests: &[QuestDef]) -> Option<String> {
        self.tracked_index()
            .filter(|&t| t < quests.len())
            .map(|i| canon_id(quests[i].id))
    }

    /// 按规范化 id 设置追踪（`None` 或未知 id 清空追踪）。
    pub fn set_tracked_id(&mut self, quests: &[QuestDef], raw_id: Option<&str>) -> bool {
        match raw_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => match find_quest(quests, &canon_id(id)) {
                Some(qi) => self.set_tracked(Some(qi)),
                None => self.set_tracked(None),
            },
            None => self.set_tracked(None),
        }
    }

    pub fn done_count(&self, total: usize) -> usize {
        (0..total).filter(|&qi| self.is_done(qi)).count()
    }

    /// 已完成任务的规范化 id 列表（按定义顺序）。
    pub fn completed_ids(&self, quests: &[QuestDef]) -> Vec<String> {
        quests
            .iter()
            .enumerate()
            .filter(|(i, _)| self.is_done(*i))
            .map(|(_, q)| canon_id(q.id))
            .collect()
    }

    pub fn counts_of(&self, qi: usize) -> Option<&[u32]> {
        self.progress
            .iter()
            .find(|p| usize::from(p.quest) == qi)
            .map(|p| p.counts.as_slice())
    }

    /// 某任务第 `oi` 个目标的当前进度。
    pub fn current_of(&self, qi: usize, oi: usize) -> u32 {
        self.counts_of(qi).and_then(|c| c.get(oi).copied()).unwrap_or(0)
    }

    pub fn set_progress(&mut self, qi: usize, counts: Vec<u32>) -> bool {
        if self.is_done(qi) {
            return false;
        }
        if let Some(slot) = self.progress.iter_mut().find(|p| usize::from(p.quest) == qi) {
            if slot.counts == counts {
                return false;
            }
            slot.counts = counts;
        } else {
            if counts.iter().all(|&c| c == 0) {
                return false;
            }
            let pos = self.progress.partition_point(|p| p.quest < qi as u16);
            self.progress.insert(pos, QuestProgress { quest: qi as u16, counts });
        }
        true
    }

    /// 按任务 id 设置进度（不受任务顺序变化影响）。
    pub fn set_progress_by_id(&mut self, quests: &[QuestDef], raw_id: &str, counts: Vec<u32>) {
        if let Some(qi) = find_quest(quests, raw_id) {
            let trimmed: Vec<u32> = quests[qi]
                .objectives
                .iter()
                .enumerate()
                .map(|(i, o)| counts.get(i).copied().unwrap_or(0).min(o.count))
                .collect();
            self.set_progress(qi, trimmed);
        }
    }

    pub fn trim_to(&mut self, quest_total: usize) {
        self.done.truncate((quest_total + 31) / 32);
        self.progress.retain(|p| usize::from(p.quest) < quest_total);
        if let Some(t) = self.tracked_index() {
            if t >= quest_total {
                self.tracked = 0;
            }
        }
    }
}
