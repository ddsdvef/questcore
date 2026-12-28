//! 内置物品/实体中文名映射表（剥离 `minecraft:` 前缀后匹配；未知 id 原样回退短 id）。
//!
//! 用于奖励文本（`中文名×数量`、`经验N`）、目标缺失前置提示等玩家可见文案。
//! 纯函数、无 Host 依赖，可单测。

/// 取短 id：去 `#` 标签前缀、去命名空间前缀（`minecraft:oak_log` → `oak_log`）。
pub fn short_id(id: &str) -> &str {
    let s = id.trim();
    let s = s.strip_prefix('#').unwrap_or(s);
    s.rsplit(':').next().unwrap_or(s)
}

/// 中文名映射：命中表返回中文，否则回退短 id 原样。
pub fn name_zh(id: &str) -> &str {
    let short = short_id(id);
    match short {
        // ---- 木材 ----
        "oak_log" => "橡木原木",
        "spruce_log" => "云杉原木",
        "birch_log" => "白桦原木",
        "jungle_log" => "丛林原木",
        "acacia_log" => "金合欢原木",
        "dark_oak_log" => "深色橡木原木",
        "mangrove_log" => "红树原木",
        "cherry_log" => "樱花原木",
        "oak_planks" => "橡木木板",
        "spruce_planks" => "云杉木板",
        "birch_planks" => "白桦木板",
        "stick" => "木棍",
        // ---- 石材与矿物 ----
        "stone" => "石头",
        "cobblestone" => "圆石",
        "deepslate" => "深板岩",
        "cobbled_deepslate" => "深板岩圆石",
        "coal" => "煤炭",
        "coal_ore" => "煤矿石",
        "iron_ore" => "铁矿石",
        "deepslate_iron_ore" => "深层铁矿石",
        "raw_iron" => "粗铁",
        "iron_ingot" => "铁锭",
        "gold_ingot" => "金锭",
        "diamond" => "钻石",
        "emerald" => "绿宝石",
        "redstone" => "红石粉",
        "copper_ingot" => "铜锭",
        "flint" => "燧石",
        // ---- 食物 ----
        "bread" => "面包",
        "apple" => "苹果",
        "golden_apple" => "金苹果",
        "baked_potato" => "烤马铃薯",
        "potato" => "马铃薯",
        "carrot" => "胡萝卜",
        "wheat" => "小麦",
        "wheat_seeds" => "小麦种子",
        "cooked_beef" => "牛排",
        "beef" => "生牛肉",
        "cooked_porkchop" => "熟猪排",
        "porkchop" => "生猪排",
        "cooked_chicken" => "熟鸡肉",
        "chicken" => "生鸡肉",
        "mutton" => "羊肉",
        "cooked_mutton" => "熟羊肉",
        "rotten_flesh" => "腐肉",
        // ---- 杂项 ----
        "torch" => "火把",
        "bone" => "骨头",
        "arrow" => "箭",
        "string" => "线",
        "gunpowder" => "火药",
        "leather" => "皮革",
        "feather" => "羽毛",
        "bow" => "弓",
        "wooden_sword" => "木剑",
        "stone_sword" => "石剑",
        "iron_sword" => "铁剑",
        "diamond_sword" => "钻石剑",
        "wooden_pickaxe" => "木镐",
        "stone_pickaxe" => "石镐",
        "iron_pickaxe" => "铁镐",
        "diamond_pickaxe" => "钻石镐",
        "wooden_axe" => "木斧",
        "stone_axe" => "石斧",
        "iron_axe" => "铁斧",
        "shield" => "盾牌",
        "bucket" => "桶",
        "water_bucket" => "水桶",
        "lava_bucket" => "熔岩桶",
        "paper" => "纸",
        "book" => "书",
        // ---- 常见实体（击杀目标） ----
        "zombie" => "僵尸",
        "skeleton" => "骷髅",
        "spider" => "蜘蛛",
        "creeper" => "苦力怕",
        "enderman" => "末影人",
        "witch" => "女巫",
        "slime" => "史莱姆",
        "zombified_piglin" => "僵尸猪灵",
        "cow" => "牛",
        "pig" => "猪",
        "sheep" => "羊",
        "rabbit" => "兔子",
        "villager" => "村民",
        _ => short,
    }
}

#[cfg(test)]
mod sanity {
    #[test]
    fn known_names_and_fallback() {
        assert_eq!(super::name_zh("minecraft:oak_log"), "橡木原木");
        assert_eq!(super::name_zh("stone"), "石头");
        assert_eq!(super::name_zh("minecraft:bread"), "面包");
        assert_eq!(super::name_zh("minecraft:apple"), "苹果");
        assert_eq!(super::name_zh("minecraft:zombie"), "僵尸");
        assert_eq!(super::name_zh("minecraft:torch"), "火把");
        // 未知 id 回退为去掉命名空间的短 id 原样
        assert_eq!(super::name_zh("mymod:mystery_item"), "mystery_item");
        assert_eq!(super::short_id("#minecraft:logs"), "logs");
    }
}
