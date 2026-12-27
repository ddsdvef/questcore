//! 任务静态定义结构（由 `data/questcore/quests/*.json` 生成到 `quests_gen.rs`）。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjKind {
    Collect,
    Break,
    Kill,
    Craft,
}

impl ObjKind {
    pub fn verb_zh(self) -> &'static str {
        match self {
            Self::Collect => "采集",
            Self::Break => "破坏",
            Self::Kill => "击杀",
            Self::Craft => "合成",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ObjectiveDef {
    pub kind: ObjKind,
    pub patterns: &'static [&'static str],
    pub count: u32,
    pub label: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewardKind {
    Item,
    Xp,
}

#[derive(Clone, Copy, Debug)]
pub struct RewardDef {
    pub kind: RewardKind,
    pub id: &'static str,
    pub amount: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct QuestDef {
    pub id: &'static str,
    pub order: i32,
    pub title: &'static str,
    pub desc: &'static str,
    pub icon: &'static str,
    pub requires: &'static [&'static str],
    pub objectives: &'static [ObjectiveDef],
    pub rewards: &'static [RewardDef],
}

/// 规范化任务 id：允许玩家只输入 `collect_logs` 而省略 `questcore:` 前缀。
pub fn normalize_id(input: &str) -> String {
    let s = input.trim();
    if s.contains(':') {
        s.to_string()
    } else {
        format!("questcore:{s}")
    }
}

pub fn find_quest(quests: &[QuestDef], id: &str) -> Option<usize> {
    let norm = normalize_id(id);
    quests.iter().position(|q| q.id == norm || q.id == id)
}

pub fn is_tag_pattern<'a>(pat: &'a str) -> Option<&'a str> {
    pat.strip_prefix('#').filter(|s| !s.is_empty())
}
