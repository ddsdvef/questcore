//! 任务静态定义结构（由 `data/questcore/quests/*.json` 经 `tools/gen_quests_rs.py` 生成到 `quests_gen.rs`）。

/// 统一规范化任务 id：trim、小写、无命名空间时补默认 `questcore:`。
/// 所有前置比较、completed 集合、tracked_id 序列化与命令参数比较都走这一个函数。
pub fn canon_id(raw: &str) -> String {
    let s = raw.trim().trim_start_matches('#').to_ascii_lowercase();
    if s.is_empty() {
        return String::new();
    }
    if s.contains(':') {
        s
    } else {
        format!("questcore:{s}")
    }
}

/// 判断两个任务 id（可一个带前缀一个不带）是否指向同一个任务。
pub fn same_id(a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    !a.is_empty() && !b.is_empty() && canon_id(a) == canon_id(b)
}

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
    pub category: &'static str,
    pub priority: i32,
    /// 节点树显式坐标（逻辑像素）；None 表示按前置深度 + 分支泳道自动布局。
    pub pos: Option<(i32, i32)>,
    /// FTB 式任务分支标识（"" = 旧 JSON 未指定；示例：main / combat / explore / merge）。
    pub branch: &'static str,
    /// 是否为可选支线（默认 false；可选支线在节点树用虚线/淡色连线与「可选」标签区分）。
    pub optional: bool,
    pub requires: &'static [&'static str],
    pub objectives: &'static [ObjectiveDef],
    pub rewards: &'static [RewardDef],
}

/// 分类显示名（常见分类给中文，自定义分类原样显示）。
pub fn category_label(cat: &str) -> String {
    match cat {
        "default" => "默认".to_string(),
        "survival" => "生存".to_string(),
        "combat" => "战斗".to_string(),
        "tech" => "技术".to_string(),
        "explore" => "探索".to_string(),
        other => other.to_string(),
    }
}

/// 分支显示名（已知分支给中文，未知分支原样显示，空串返回空串）。
pub fn branch_label(b: &str) -> &str {
    match b {
        "main" => "主线",
        "combat" => "战斗支线",
        "explore" => "探索支线",
        "merge" => "汇合",
        other => other,
    }
}

/// 节点树泳道键：有 `branch` 用 `branch`，旧 JSON（branch 为空）退回分类名分道排布。
pub fn lane_of(q: &QuestDef) -> &str {
    if q.branch.is_empty() {
        q.category
    } else {
        q.branch
    }
}

/// 规范化任务 id：允许玩家只输入 `collect_logs` 而省略 `questcore:` 前缀。
pub fn normalize_id(input: &str) -> String {
    canon_id(input)
}

/// 在任务表中按规范化 id 查找（定义 id 带不带前缀都能匹配）。
pub fn find_quest(quests: &[QuestDef], id: &str) -> Option<usize> {
    let norm = canon_id(id);
    if norm.is_empty() {
        return None;
    }
    let _ = &norm;
    quests.iter().position(|q| same_id(q.id, id))
}

pub fn is_tag_pattern<'a>(pat: &'a str) -> Option<&'a str> {
    pat.strip_prefix('#').filter(|s| !s.is_empty())
}
