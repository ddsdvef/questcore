//! 玩家任务进度状态（纯数据，附件持久化 + sync + copy_on_death）。
//!
//! 紧凑编码：
//! - `tracked`: 追踪任务索引 + 1（0 = 未追踪）
//! - `done`: 已完成任务位图（按任务索引 bit 位，变长 LE u32 字节串）
//! - `cur`: 每个有进度的任务一个记录 `[q_index: u16, obj_count: u8, progresses: u32 * obj_count]`，
//!   按 `q_index` 严格升序排列（编码确定性保证，只在变化时写附件）。

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct QuestProgress {
    pub quest: u16,
    pub counts: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerQuestState {
    pub tracked: u16, // 0 = none, otherwise quest_index + 1
    pub done: Vec<u32>,
    pub progress: Vec<QuestProgress>,
}

impl Default for PlayerQuestState {
    fn default() -> Self {
        Self {
            tracked: 0,
            done: Vec::new(),
            progress: Vec::new(),
        }
    }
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

    pub fn counts_of(&self, qi: usize) -> Option<&[u32]> {
        self.progress
            .iter()
            .find(|p| usize::from(p.quest) == qi)
            .map(|p| p.counts.as_slice())
    }

    /// 写入某任务各目标的进度（未变化则返回 false，不写附件）。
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
