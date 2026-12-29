//! 任务定义模型与 JSON 解析。
//! 数据放在 data/questcore/quests/*.json，编译前由 tools/gen_quests_rs.py 生成 `QUEST_SOURCES`；
//! 运行时逐文件独立解析：单个文件损坏只记入 `LoadReport.errors` 并跳过，绝不 panic。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use mod_api::{serde_json, serde_json::Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjType {
    Craft,
    Break,
    Kill,
}

impl ObjType {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "craft" | "item_crafted" => Some(Self::Craft),
            "break" | "destroy" | "player_destroyed_block" => Some(Self::Break),
            "kill" | "living_death" => Some(Self::Kill),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reward {
    Item { item: String, count: u32 },
    Xp { count: i32 },
}

impl Reward {
    pub fn summary(&self) -> String {
        match self {
            Self::Item { item, count } => format!("{item} x{count}"),
            Self::Xp { count } => format!("经验值 +{count}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Objective {
    pub kind: ObjType,
    /// 目标 id（`minecraft:stone`）或物品/方块标签（`#minecraft:planks`）；支持用 `|` 分隔多个候选。
    pub target: String,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quest {
    pub id: String,
    pub chapter: String,
    pub title: String,
    pub description: String,
    pub objective: Objective,
    pub prerequisites: Vec<String>,
    pub reward: Reward,
}

/// 规范化任务 id：去空白、去开头 `#`、转小写；没有命名空间时补 `questcore:`。
pub fn canon_id(raw: &str) -> String {
    let s = raw.trim().trim_start_matches('#').to_ascii_lowercase();
    if s.is_empty() {
        return s;
    }
    if s.contains(':') { s } else { format!("questcore:{s}") }
}

/// 规范化目标 id（保留开头 `#` 表示标签，其余转小写）。
pub fn canon_target(raw: &str) -> String {
    raw.trim()
        .split('|')
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("|")
}

fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b':' | b'_' | b'-' | b'.' | b'/')
        })
}

pub fn parse_quest_json(text: &str) -> Result<Quest, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("JSON 语法错误: {e}"))?;
    parse_quest_value(&v)
}

pub fn parse_quest_value(v: &Value) -> Result<Quest, String> {
    if !v.is_object() {
        return Err("任务根节点必须是 JSON 对象".into());
    }
    let raw_id = v.get("id").and_then(Value::as_str).ok_or("缺少字符串字段 id")?;
    let id = canon_id(raw_id);
    if !valid_id(&id) {
        return Err(format!("非法任务 id: {raw_id}"));
    }

    let chapter = v
        .get("chapter")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("默认章节")
        .to_string();
    let title = v
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("缺少非空 title")?
        .to_string();
    let description = v
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let obj = v.get("objective").ok_or("缺少 objective 对象")?;
    let kind_str = obj.get("type").and_then(Value::as_str).ok_or("objective 缺少 type")?;
    let kind = ObjType::parse(kind_str)
        .ok_or_else(|| format!("不支持的 objective.type '{kind_str}'（仅支持 craft/break/kill）"))?;
    let raw_target = obj
        .get("target")
        .and_then(Value::as_str)
        .ok_or("objective 缺少字符串 target")?;
    let target = canon_target(raw_target);
    if target.is_empty() {
        return Err("objective.target 不能为空".into());
    }
    let count_u64 = obj.get("count").and_then(Value::as_u64).unwrap_or(0);
    if count_u64 == 0 || count_u64 > 1_000_000 {
        return Err(format!("objective.count 必须在 1..=1000000 之间，当前 {count_u64}"));
    }
    let objective = Objective { kind, target, count: count_u64 as u32 };

    let mut prerequisites = Vec::new();
    if let Some(arr) = v.get("prerequisites").and_then(Value::as_array) {
        for p in arr {
            let Some(s) = p.as_str() else {
                return Err("prerequisites 元素必须是字符串 id".into());
            };
            let pid = canon_id(s);
            if !valid_id(&pid) {
                return Err(format!("非法前置任务 id: {s}"));
            }
            if pid == id {
                return Err(format!("任务 {id} 不能以前置依赖自己"));
            }
            if !prerequisites.contains(&pid) {
                prerequisites.push(pid);
            }
        }
    }

    let rw = v.get("reward").ok_or("缺少 reward 对象")?;
    let rw_type = rw.get("type").and_then(Value::as_str).unwrap_or("").trim();
    let reward = match rw_type {
        "item" => {
            let item = rw
                .get("item")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("item 奖励缺少非空 item 字段")?
                .to_ascii_lowercase();
            let count = rw.get("count").and_then(Value::as_u64).unwrap_or(0);
            if count == 0 || count > 9999 {
                return Err(format!("item 奖励 count 必须在 1..=9999，当前 {count}"));
            }
            Reward::Item { item, count: count as u32 }
        }
        "xp" => {
            let count = rw.get("count").and_then(Value::as_u64).unwrap_or(0);
            if count == 0 || count > 1_000_000 {
                return Err(format!("xp 奖励 count 必须在 1..=1000000，当前 {count}"));
            }
            Reward::Xp { count: count as i32 }
        }
        other => return Err(format!("不支持的 reward.type '{other}'（支持 item/xp）")),
    };

    Ok(Quest { id, chapter, title, description, objective, prerequisites, reward })
}

#[derive(Clone, Debug, Default)]
pub struct QuestCatalog {
    pub quests: Vec<Quest>,
    pub by_id: BTreeMap<String, usize>,
    pub chapters: Vec<String>,
    pub errors: Vec<String>,
}

impl QuestCatalog {
    pub fn find(&self, raw_id: &str) -> Option<usize> {
        self.by_id.get(&canon_id(raw_id)).copied()
    }
}

/// 从一组 (文件名, JSON 文本) 构建任务目录：
/// 1. 单文件解析失败 → 记录错误并跳过；
/// 2. 重复 id → 记录错误并跳过后者；
/// 3. 前置指向不存在的任务或存在循环依赖 → 记录错误并剔除受影响任务，保证剩下的是可完成的 DAG。
pub fn build_catalog(sources: &[(&str, &str)]) -> QuestCatalog {
    let mut cat = QuestCatalog::default();
    let mut seen = BTreeSet::new();

    for (name, text) in sources {
        match parse_quest_json(text) {
            Ok(q) => {
                if !seen.insert(q.id.clone()) {
                    cat.errors.push(format!("{name}: 重复任务 id {}，已跳过后者", q.id));
                    continue;
                }
                cat.quests.push(q);
            }
            Err(e) => cat.errors.push(format!("{name}: {e}（已跳过）")),
        }
    }

    // 校验前置是否存在（迭代剔除，直到所有前置都能解析到现存任务）
    loop {
        let ids: BTreeSet<String> = cat.quests.iter().map(|q| q.id.clone()).collect();
        let mut remove_ids = Vec::new();
        for q in &cat.quests {
            for pre in &q.prerequisites {
                if !ids.contains(pre) {
                    cat.errors.push(format!("任务 {} 的前置 {} 不存在，已跳过该任务", q.id, pre));
                    remove_ids.push(q.id.clone());
                    break;
                }
            }
        }
        if remove_ids.is_empty() {
            break;
        }
        cat.quests.retain(|q| !remove_ids.contains(&q.id));
    }

    // Kahn 拓扑检测循环依赖；剔除处于环中或依赖环的任务
    loop {
        let ids: BTreeSet<String> = cat.quests.iter().map(|q| q.id.clone()).collect();
        let mut done = BTreeSet::new();
        loop {
            let mut progressed = false;
            for q in &cat.quests {
                if done.contains(&q.id) {
                    continue;
                }
                if q.prerequisites.iter().all(|p| !ids.contains(p) || done.contains(p)) {
                    done.insert(q.id.clone());
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
        let bad: Vec<String> = cat
            .quests
            .iter()
            .filter(|q| !done.contains(&q.id))
            .map(|q| q.id.clone())
            .collect();
        if bad.is_empty() {
            break;
        }
        for id in &bad {
            cat.errors.push(format!("任务 {id} 存在循环前置依赖，已跳过"));
        }
        cat.quests.retain(|q| done.contains(&q.id));
    }

    cat.by_id = cat
        .quests
        .iter()
        .enumerate()
        .map(|(i, q)| (q.id.clone(), i))
        .collect();
    for q in &cat.quests {
        if !cat.chapters.contains(&q.chapter) {
            cat.chapters.push(q.chapter.clone());
        }
    }
    cat
}

static CATALOG: OnceLock<QuestCatalog> = OnceLock::new();

/// 目标匹配：候选 token 支持普通 id（`minecraft:stone`）与标签（`#minecraft:planks`），以 `|` 分隔。
/// `hit` 接收 `(token, is_tag)`，返回该 token 是否命中事件侧的真实 id/tag 集合。
pub fn target_matches_any(target: &str, candidates: &BTreeSet<String>) -> bool {
    target.split('|').map(str::trim).filter(|s| !s.is_empty()).any(|token| {
        if let Some(tag) = token.strip_prefix('#') {
            let tag_full = if tag.contains(':') { tag.to_string() } else { format!("minecraft:{tag}") };
            candidates.contains(&format!("#{tag_full}")) || candidates.contains(&tag_full)
        } else {
            candidates.contains(token)
        }
    })
}

pub fn catalog() -> &'static QuestCatalog {
    CATALOG.get_or_init(|| crate::quest_def::build_catalog(crate::quests_gen::QUEST_SOURCES))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, pre: &[&str]) -> String {
        let pres: Vec<String> = pre.iter().map(|p| format!("\"{p}\"")).collect();
        format!(
            r##"{{"id":"{id}","title":"T {id}","description":"d","objective":{{"type":"craft","target":"#minecraft:planks","count":4}},"prerequisites":[{}],"reward":{{"type":"xp","count":10}}}}"##,
            pres.join(",")
        )
    }

    #[test]
    fn canon_id_normalizes() {
        assert_eq!(canon_id(" QuestCore:Mine_Stone "), "questcore:mine_stone");
        assert_eq!(canon_id("mine_stone"), "questcore:mine_stone");
    }

    #[test]
    fn bad_json_or_fields_are_skipped_not_panicking() {
        let good = sample("a", &[]);
        let sources = vec![
            ("good.json", good.as_str()),
            ("broken.json", "{not json"),
            ("unknown_obj.json", r##"{"id":"b","title":"x","objective":{"type":"collect","target":"minecraft:oak_log","count":1},"reward":{"type":"xp","count":5}}"##),
            ("bad_reward.json", r##"{"id":"c","title":"x","objective":{"type":"kill","target":"minecraft:zombie","count":1},"reward":{"type":"item","count":0}}"##),
        ];
        let cat = build_catalog(&sources);
        assert_eq!(cat.quests.len(), 1);
        assert_eq!(cat.quests[0].id, "questcore:a");
        assert_eq!(cat.errors.len(), 3);
    }

    #[test]
    fn missing_prereq_and_cycles_are_removed() {
        let sources = vec![
            ("a.json", sample("a", &["b"])),
            ("b.json", sample("b", &["a"])),
            ("c.json", sample("c", &["ghost"])),
            ("d.json", sample("d", &[])),
            ("e.json", sample("e", &["d"])),
        ];
        let cat = build_catalog(&sources.iter().map(|(n, t)| (*n, t.as_str())).collect::<Vec<_>>());
        let ids: Vec<&str> = cat.quests.iter().map(|q| q.id.as_str()).collect();
        assert_eq!(ids, vec!["questcore:d", "questcore:e"]);
    }
}
