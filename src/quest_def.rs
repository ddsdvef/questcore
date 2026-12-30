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
    /// 提交物品：背包里凑够 `target`（物品 id 或 `#tag`）的 `count` 个后由 `/quest submit` 扣除。
    SubmitItem,
    /// 熔炼：从熔炉/高炉/烟熏炉取出成品（`item_smelted`，服务端侧）。
    Smelt,
    /// 钓鱼：收竿得到的渔获（`item_fished`，服务端）。
    Fish,
    /// 放置方块：玩家放置方块（`entity_place` 中 placer 是玩家，服务端）。
    Place,
    /// 入睡：在床上睡到天亮后离床（`player_bed_leave`，排除 `wake_immediately`）。
    Sleep,
    /// 抵达维度：跨维度传送落地（`player_changed_dimension`，每次传送只触发一次）。
    Dimension,
    /// 驯服动物：`animal_tame` 的 tamer。
    Tame,
    /// 附魔：在附魔台完成一次附魔（`enchant_item`）。
    Enchant,
    /// 村民/流浪商人交易：`trade_with_villager` 的当前操作玩家。
    Trade,
}

impl ObjType {
    pub fn word(self) -> &'static str {
        match self {
            Self::Craft => "合成",
            Self::Break => "破坏",
            Self::Kill => "击杀",
            Self::SubmitItem => "提交",
            Self::Smelt => "熔炼",
            Self::Fish => "钓鱼",
            Self::Place => "放置",
            Self::Sleep => "入睡",
            Self::Dimension => "抵达",
            Self::Tame => "驯服",
            Self::Enchant => "附魔",
            Self::Trade => "交易",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "craft" | "item_crafted" => Some(Self::Craft),
            "break" | "destroy" | "player_destroyed_block" => Some(Self::Break),
            "kill" | "living_death" => Some(Self::Kill),
            "submit_item" | "submit" => Some(Self::SubmitItem),
            "smelt" | "smelt_item" | "item_smelted" => Some(Self::Smelt),
            "fish" | "fishing" | "item_fished" => Some(Self::Fish),
            "place" | "place_block" | "entity_place" => Some(Self::Place),
            "sleep" | "sleep_in_bed" | "player_bed_leave" => Some(Self::Sleep),
            "dimension" | "changed_dimension" | "player_changed_dimension" => Some(Self::Dimension),
            "tame" | "tame_animal" | "animal_tame" => Some(Self::Tame),
            "enchant" | "enchant_item" => Some(Self::Enchant),
            "trade" | "villager_trade" | "trade_with_villager" => Some(Self::Trade),
            _ => None,
        }
    }

}

/// 面向玩家的目标名称：`*` 通配与特殊类型（入睡）给出自然中文，其余走 `label_of_target`。
pub fn objective_label(kind: ObjType, target: &str) -> String {
    if target.trim() == "*" {
        return match kind {
            ObjType::Trade => "任意交易".to_string(),
            ObjType::Place => "任意方块".to_string(),
            ObjType::Tame => "任意动物".to_string(),
            ObjType::Fish => "任意渔获".to_string(),
            ObjType::Smelt => "任意成品".to_string(),
            ObjType::Enchant => "任意物品".to_string(),
            _ => "任意物品".to_string(),
        };
    }
    match kind {
        ObjType::Sleep => "睡到天亮".to_string(),
        _ => label_of_target(target),
    }
}

/// 随机奖励池里的一个条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolEntry {
    pub item: String,
    pub count: u32,
    pub weight: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reward {
    Item { item: String, count: u32 },
    Xp { count: i32 },
    /// 随机奖励：按权重从 `pool` 抽 `rolls` 次（每次独立抽 1 条）。
    Random { rolls: u32, pool: Vec<PoolEntry> },
}

impl Reward {
    /// 面向玩家的一行中文摘要（绝不出现 `minecraft:` 原始 id）。
    pub fn summary(&self) -> String {
        match self {
            Self::Item { item, count } => format!("{} x{count}", label_of_item_id(item)),
            Self::Xp { count } => format!("经验值 +{count}"),
            Self::Random { rolls, pool } => {
                format!("随机奖励（{} 选 {}）", pool.len(), (*rolls).max(1))
            }
        }
    }
}

/// 权重池总权重（0 表示空池 / 全 0 权重，调用方必须安全跳过）。
pub fn pool_total(pool: &[PoolEntry]) -> u32 {
    pool.iter().map(|e| e.weight).fold(0u32, |a, b| a.saturating_add(b))
}

/// 纯权重抽取：`roll` 取 `0..pool_total(pool)`，返回命中的池下标。
/// 空池 / 全 0 权重 / `roll` 越界都返回 `None`，绝不 panic。
pub fn pick_weighted(pool: &[PoolEntry], roll: u32) -> Option<usize> {
    let total = pool_total(pool);
    if total == 0 || roll >= total {
        return None;
    }
    let mut acc = 0u32;
    for (i, e) in pool.iter().enumerate() {
        acc = acc.saturating_add(e.weight);
        if roll < acc {
            return Some(i);
        }
    }
    None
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
    /// 章节组名（顶层分组，如「第一章 · 新手启程」）。
    pub group: String,
    /// 章节名（组内章节，如「初入荒野」）；画布一次显示一个章节内的全部任务节点。
    pub chapter: String,
    pub title: String,
    /// 可选阶段标题，如「第三步：夜晚试炼」；HUD 第一行优先显示它。空缺时回退 `title`。
    pub subttitle: String,
    pub description: String,
    /// 可选 HUD 简短提示（1~2 行内自动换行）；空缺时回退 `description`。
    pub short_hint: String,
    /// 可选图标物品 id（如 `minecraft:iron_sword`）；空缺时按目标推导（`objective_item_id`）。
    pub icon: String,
    pub objective: Objective,
    pub prerequisites: Vec<String>,
    pub reward: Reward,
}

/// 目标 id 末尾段 -> 中文短名（用于 HUD 与节点文本）；未知就用末尾段原文。
pub fn label_of_target(target: &str) -> String {
    let first = target.split('|').next().unwrap_or(target).trim();
    if first == "*" {
        return "任意物品".to_string();
    }
    if let Some(tag) = first.strip_prefix('#') {
        let full = tag.split(':').next().unwrap_or(tag);
        let mut last = tag;
        for part in tag.split(':') {
            last = part;
        }
        let _ = full;
        return match last {
            "planks" => "木板".to_string(),
            "logs" => "原木".to_string(),
            _ => last.to_string(),
        };
    }
    let mut tail = first;
    for part in first.split(':') {
        tail = part;
    }
    match tail {
        "stone" => "石头".to_string(),
        "oak_planks" => "木板".to_string(),
        "oak_log" => "原木".to_string(),
        "stone_pickaxe" => "石镐".to_string(),
        "iron_pickaxe" => "铁镐".to_string(),
        "diamond_pickaxe" => "钻石镐".to_string(),
        "iron_sword" => "铁剑".to_string(),
        "diamond_sword" => "钻石剑".to_string(),
        "diamond_axe" => "钻石斧".to_string(),
        "stick" => "木棍".to_string(),
        "coal" => "煤炭".to_string(),
        "dirt" => "泥土".to_string(),
        "paper" => "纸".to_string(),
        "book" => "书".to_string(),
        "bread" => "面包".to_string(),
        "apple" => "苹果".to_string(),
        "rotten_flesh" => "腐肉".to_string(),
        "bone" => "骨头".to_string(),
        "arrow" => "箭".to_string(),
        "iron_ore" => "铁矿石".to_string(),
        "diamond_ore" => "钻石矿石".to_string(),
        "diamond" => "钻石".to_string(),
        "emerald" => "绿宝石".to_string(),
        "iron_ingot" => "铁锭".to_string(),
        "gold_ingot" => "金锭".to_string(),
        "golden_apple" => "金苹果".to_string(),
        "torch" => "火把".to_string(),
        "zombie" => "僵尸".to_string(),
        "skeleton" => "骷髅".to_string(),
        "cow" => "牛".to_string(),
        "pig" => "猪".to_string(),
        "sheep" => "羊".to_string(),
        "wolf" => "狼".to_string(),
        "spider" => "蜘蛛".to_string(),
        "creeper" => "苦力怕".to_string(),
        "drowned" => "溺尸".to_string(),
        "glider" => "幻翼".to_string(),
        "experience_bottle" => "附魔之瓶".to_string(),
        "enchanted_book" => "附魔书".to_string(),
        "iron_chestplate" => "铁胸甲".to_string(),
        "string" => "线".to_string(),
        "gunpowder" => "火药".to_string(),
        "white_wool" => "白色羊毛".to_string(),
        "flint" => "燧石".to_string(),
        "gravel" => "沙砾".to_string(),
        "coal_ore" => "煤矿石".to_string(),
        "obsidian" => "黑曜石".to_string(),
        "crafting_table" => "工作台".to_string(),
        "oak_fence" => "橡木围栏".to_string(),
        "bow" => "弓".to_string(),
        "stone_sword" => "石剑".to_string(),
        // —— 新增目标类型用到/可能用到的中文名 ——
        "bed" => "床".to_string(),
        "charcoal" => "木炭".to_string(),
        "cod" => "鳕鱼".to_string(),
        "salmon" => "鲑鱼".to_string(),
        "tropical_fish" => "热带鱼".to_string(),
        "pufferfish" => "河豚".to_string(),
        "fishing_rod" => "钓鱼竿".to_string(),
        "the_nether" => "下界".to_string(),
        "the_end" => "末地".to_string(),
        "overworld" => "主世界".to_string(),
        "cat" => "猫".to_string(),
        "parrot" => "鹦鹉".to_string(),
        "horse" => "马".to_string(),
        "donkey" => "驴".to_string(),
        "mule" => "骡".to_string(),
        "llama" => "羊驼".to_string(),
        "villager" => "村民".to_string(),
        "wandering_trader" => "流浪商人".to_string(),
        "wheat" => "小麦".to_string(),
        "raw_iron" => "粗铁".to_string(),
        "raw_gold" => "粗金".to_string(),
        "raw_copper" => "粗铜".to_string(),
        "copper_ingot" => "铜锭".to_string(),
        "cobblestone" => "圆石".to_string(),
        "furnace" => "熔炉".to_string(),
        "glass" => "玻璃".to_string(),
        "cooked_beef" => "牛排".to_string(),
        "cooked_porkchop" => "熟猪排".to_string(),
        "cooked_chicken" => "熟鸡肉".to_string(),
        "cooked_mutton" => "熟羊肉".to_string(),
        "baked_potato" => "烤马铃薯".to_string(),
        "leather" => "皮革".to_string(),
        "feather" => "羽毛".to_string(),
        "ink_sac" => "墨囊".to_string(),
        "enchanting_table" => "附魔台".to_string(),
        "lapis_lazuli" => "青金石".to_string(),
        "flint_and_steel" => "打火石".to_string(),
        "iron_helmet" => "铁头盔".to_string(),
        "iron_leggings" => "铁护腿".to_string(),
        "iron_boots" => "铁靴子".to_string(),
        "shield" => "盾牌".to_string(),
        _ => tail.to_string(),
    }
}

/// 物品 id -> 中文短名（奖励列表与弹窗显示）；未知就用末尾段原文。
pub fn label_of_item_id(item: &str) -> String {
    label_of_target(item)
}

/// 目标图标可用的物品 id（标签型目标只在已知映射里找一个代表物品；否则 None）。
pub fn objective_item_id(target: &str) -> Option<String> {
    let first = target.split('|').next().unwrap_or(target).trim();
    if first == "*" {
        return None;
    }
    if first.strip_prefix('#').is_some() {
        let id = first.trim_start_matches('#');
        let full = if id.contains(':') { id.to_string() } else { format!("minecraft:{id}") };
        return match full.as_str() {
            "minecraft:planks" => Some("minecraft:oak_planks".to_string()),
            "minecraft:logs" => Some("minecraft:oak_log".to_string()),
            _ => None,
        };
    }
    Some(first.to_string())
}

/// 某任务用于展示的图标物品 id：优先 JSON 显式 `icon`，否则由目标推导。
/// 实体目标（kill）没有对应物品，必须由 JSON 的 `icon` 提供；都没有返回空串。
pub fn quest_icon_id(q: &Quest) -> String {
    if !q.icon.is_empty() {
        return q.icon.clone();
    }
    objective_item_id(&q.objective.target).unwrap_or_default()
}

/// HUD 第二行：`击杀：僵尸 0/5` / `合成：木板 0/8`。
pub fn objective_line(q: &Quest, cur: u32) -> String {
    format!(
        "{}：{} {}/{}",
        q.objective.kind.word(),
        objective_label(q.objective.kind, &q.objective.target),
        cur,
        q.objective.count
    )
}

/// 任务首行标题：优先 subttitle，回退 title。
pub fn headline(q: &Quest) -> String {
    if q.subttitle.is_empty() { q.title.clone() } else { q.subttitle.clone() }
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

    let group = v
        .get("group")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("默认章节组")
        .to_string();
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
    // 可选阶段标题：`subtitle` 优先，向后兼容旧名 `step`
    let subttitle = v
        .get("subtitle")
        .and_then(Value::as_str)
        .or_else(|| v.get("step").and_then(Value::as_str))
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let short_hint = v
        .get("short_hint")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let icon = v
        .get("icon")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();

    let obj = v.get("objective").ok_or("缺少 objective 对象")?;
    let kind_str = obj.get("type").and_then(Value::as_str).ok_or("objective 缺少 type")?;
    let kind = ObjType::parse(kind_str)
        .ok_or_else(|| {
            format!(
                "不支持的 objective.type '{kind_str}'（仅支持 craft/break/kill/submit_item/smelt/fish/place/sleep/dimension/tame/enchant/trade）"
            )
        })?;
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
        "random" => {
            let rolls = rw.get("rolls").and_then(Value::as_u64).unwrap_or(1).clamp(1, 64) as u32;
            let arr = rw.get("pool").and_then(Value::as_array);
            let mut pool: Vec<PoolEntry> = Vec::new();
            if let Some(arr) = arr {
                for e in arr {
                    let Some(item) = e
                        .get("item")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_ascii_lowercase)
                    else {
                        continue;
                    };
                    let count = e.get("count").and_then(Value::as_u64).unwrap_or(0);
                    if count == 0 || count > 9999 {
                        continue;
                    }
                    let weight = e.get("weight").and_then(Value::as_u64).unwrap_or(1).min(1000) as u32;
                    if weight == 0 {
                        continue;
                    }
                    pool.push(PoolEntry { item, count: count as u32, weight });
                }
            }
            if pool.is_empty() {
                // 坏池（缺 pool / 全非法条目）：安全跳过该任务，不崩
                return Err("random 奖励的 pool 为空或全部条目非法".to_string());
            }
            Reward::Random { rolls, pool }
        }
        other => return Err(format!("不支持的 reward.type '{other}'（支持 item/xp/random）")),
    };

    Ok(Quest { id, group, chapter, title, subttitle, description, short_hint, icon, objective, prerequisites, reward })
}

#[derive(Clone, Debug, Default)]
pub struct QuestCatalog {
    pub quests: Vec<Quest>,
    pub by_id: BTreeMap<String, usize>,
    /// 章节组名（按首次出现顺序）。
    pub groups: Vec<String>,
    /// 章节名（按首次出现顺序）。
    pub chapters: Vec<String>,
    /// 与 `chapters` 一一对应的章节组名。
    pub chapter_group: Vec<String>,
    /// 每个章节组下的章节索引（与 `groups` 一一对应）。
    pub group_chapters: Vec<Vec<usize>>,
    pub errors: Vec<String>,
}

impl QuestCatalog {
    pub fn find(&self, raw_id: &str) -> Option<usize> {
        self.by_id.get(&canon_id(raw_id)).copied()
    }

    /// 章节所属的章节组索引。
    pub fn group_index_of_chapter(&self, chapter_idx: usize) -> Option<usize> {
        let name = self.chapter_group.get(chapter_idx)?;
        self.groups.iter().position(|g| g == name)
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
        if !cat.groups.contains(&q.group) {
            cat.groups.push(q.group.clone());
            cat.group_chapters.push(Vec::new());
        }
        if !cat.chapters.contains(&q.chapter) {
            let gi = cat.groups.iter().position(|g| g == &q.group).unwrap_or(0);
            cat.chapters.push(q.chapter.clone());
            cat.chapter_group.push(q.group.clone());
            let ci = cat.chapters.len() - 1;
            if let Some(list) = cat.group_chapters.get_mut(gi) {
                list.push(ci);
            }
        }
    }
    cat
}

static CATALOG: OnceLock<QuestCatalog> = OnceLock::new();

/// 目标匹配：候选 token 支持普通 id（`minecraft:stone`）与标签（`#minecraft:planks`），以 `|` 分隔。
/// `hit` 接收 `(token, is_tag)`，返回该 token 是否命中事件侧的真实 id/tag 集合。
pub fn target_matches_any(target: &str, candidates: &BTreeSet<String>) -> bool {
    target.split('|').map(str::trim).filter(|s| !s.is_empty()).any(|token| {
        // `*` 通配：任何事件都算命中（用于「任意物品 / 任意交易」类目标）
        if token == "*" {
            return true;
        }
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
    fn optional_subtitle_and_short_hint_are_bacward_compattible() {
        // 旧 JSON（没有 subttitle / short_hint）解析后两字段为空，headline 回退 title
        let old = parse_quest_json(&sample("old", &[])).unwrap();
        assert!(old.subttitle.is_empty());
        assert!(old.short_hint.is_empty());
        assert_eq!(headline(&old), old.title);
        // 新 JSON 有这两个可选字段
        let new = parse_quest_json(r##"{"id":"n","title":"T n","subtitle":"第一步：新程","short_hint":"砍树去！","description":"d","objective":{"type":"craft","target":"#minecraft:planks","count":4},"prerequisites":[],"reward":{"type":"xp","count":10}}"##).unwrap();
        assert_eq!(new.subttitle, "第一步：新程");
        assert_eq!(new.short_hint, "砍树去！");
        assert_eq!(headline(&new), "第一步：新程");
        // 内置 5 个任务都有 subttitle 与 short_hint（HUD 三行需求）
        for q in &catalog().quests {
            assert!(!q.subttitle.is_empty(), "内置任务 {} 缺 subttitle", q.id);
            assert!(!q.short_hint.is_empty(), "内置任务 {} 缺 short_hint", q.id);
        }
        // objective_line 格式：`合成：木板 0/8`（中文名 + 进度）
        assert_eq!(objective_line(&catalog().quests[0], 0), "合成：木板 0/8");
        // 旧字段名 step 也兼容为阶段标题（subtitle 缺省时回退）
        let stepped = parse_quest_json(r##"{"id":"s","title":"T s","step":"旧步名","description":"d","objective":{"type":"craft","target":"#minecraft:planks","count":4},"prerequisites":[],"reward":{"type":"xp","count":10}}"##).unwrap();
        assert_eq!(stepped.subttitle, "旧步名");
        assert_eq!(headline(&stepped), "旧步名");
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
